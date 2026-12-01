//! The terminal UI: turns terminal events into the core's keys and actions,
//! and draws [`Screen`]. No selection, filter or sort logic lives here.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Row, Sparkline, Table, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::health::Verdict;
use crate::history::{Entry, History, Kind};
use crate::keys::{KEYS, Key};
use crate::monitor::{Action, Monitor, Preview, Screen};
use crate::snapshot::{now_ms, read};
use crate::tables::{TABS, Tab, clean};
use crate::tap::{Feed, Start, Tap};

/// Where things were drawn, for mouse hit-testing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Regions {
    /// Screen row of the tab bar, and each tab's column range.
    pub tabs: (u16, Vec<(u16, u16)>),
    /// Screen row of the table header, and each column's range.
    pub header: (u16, Vec<(u16, u16)>),
    /// The table body: first screen row and number of rows.
    pub body: (u16, u16),
    /// The list's column range (the detail pane sits to its right).
    pub list: (u16, u16),
    /// Help covers the screen: clicks select nothing.
    pub modal: bool,
}

const fn inside(x: u16, (from, to): (u16, u16)) -> bool {
    x >= from && x < to
}

impl Regions {
    /// The action a mouse event stands for. A click on the body gives the
    /// row on screen; [`Monitor::apply`] adds the scroll offset.
    #[must_use]
    pub fn mouse(&self, m: MouseEvent) -> Option<Action> {
        match m.kind {
            MouseEventKind::ScrollUp => Some(Action::Up),
            MouseEventKind::ScrollDown => Some(Action::Down),
            MouseEventKind::Down(MouseButton::Left) if self.modal => None,
            MouseEventKind::Down(MouseButton::Left) => {
                if m.row == self.tabs.0 {
                    return self
                        .tabs
                        .1
                        .iter()
                        .position(|&r| inside(m.column, r))
                        .map(Action::SelectTab);
                }
                if m.row == self.header.0 {
                    return self
                        .header
                        .1
                        .iter()
                        .position(|&r| inside(m.column, r))
                        .map(Action::SortBy);
                }
                let (top, rows) = self.body;
                (m.row >= top && m.row < top.saturating_add(rows) && inside(m.column, self.list))
                    .then(|| Action::Click(usize::from(m.row - top)))
            }
            _ => None,
        }
    }
}

/// The core's key for a terminal key event, if it has one.
#[must_use]
pub fn key(e: &KeyEvent) -> Option<Key> {
    if e.kind != KeyEventKind::Press {
        return None;
    }
    let ctrl = e.modifiers.contains(KeyModifiers::CONTROL);
    let shift = e.modifiers.contains(KeyModifiers::SHIFT);
    Some(match e.code {
        KeyCode::Char(c) if ctrl => Key::Ctrl(c),
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::F(n) if shift => Key::ShiftF(n),
        KeyCode::F(n) => Key::F(n),
        _ => return None,
    })
}

const fn verdict_style(v: Verdict) -> Style {
    match v {
        Verdict::Ok => Style::new().fg(Color::Green),
        Verdict::Warn => Style::new().fg(Color::Yellow),
        Verdict::Alarm => Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
    }
}

fn cell(text: &str, hits: Option<&Vec<usize>>) -> Line<'static> {
    let hit = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    Line::from(
        clean(text)
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let style = if hits.is_some_and(|h| h.contains(&i)) {
                    hit
                } else {
                    Style::new()
                };
                Span::styled(c.to_string(), style)
            })
            .collect::<Vec<_>>(),
    )
}

/// Column widths that fit `total` exactly with one space between columns,
/// so ratatui never shrinks a column and the header hit ranges match what
/// is drawn: each column its widest text (at most 60), the widest cut down
/// first when they do not fit, the last column taking any room left.
fn widths(screen: &Screen, total: u16) -> Vec<u16> {
    let t = &screen.table;
    let natural: Vec<u16> = t
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let widest = t
                .rows
                .iter()
                .filter_map(|r| r.get(i))
                .map(|s| s.chars().count())
                .chain([c.chars().count() + 2])
                .max()
                .unwrap_or(0);
            u16::try_from(widest.min(60)).unwrap_or(60)
        })
        .collect();
    let gaps = u16::try_from(natural.len().saturating_sub(1)).unwrap_or(u16::MAX);
    let room = total.saturating_sub(gaps);
    let fits =
        |cap: u16| natural.iter().map(|&w| u32::from(w.min(cap))).sum::<u32>() <= u32::from(room);
    // The largest cap that fits; 0 when not even one cell per column fits.
    let cap = (0..=60u16).rev().find(|&c| fits(c)).unwrap_or(0);
    let mut w: Vec<u16> = natural.iter().map(|&n| n.min(cap)).collect();
    let used: u16 = w.iter().sum();
    if let Some(last) = w.last_mut() {
        *last += room.saturating_sub(used);
    }
    w
}

/// The preview pane: the message's lines from its scroll offset, every
/// match marked and the current one reversed.
fn preview(frame: &mut Frame<'_>, area: Rect, p: &Preview) {
    let hit = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let current = p.current.and_then(|i| p.matches.get(i)).copied();
    let lines: Vec<Line<'_>> = p
        .lines
        .iter()
        .enumerate()
        .skip(p.scroll)
        .map(|(n, text)| {
            let marks: Vec<_> = p.matches.iter().filter(|m| m.0 == n).collect();
            Line::from(
                text.chars()
                    .enumerate()
                    .map(|(i, c)| {
                        let inside = |m: &(usize, usize, usize)| i >= m.1 && i < m.2;
                        let style = if current.is_some_and(|m| inside(&m)) {
                            hit.add_modifier(Modifier::REVERSED)
                        } else if marks.iter().any(|m| inside(m)) {
                            hit
                        } else {
                            Style::new()
                        };
                        Span::styled(c.to_string(), style)
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let title = match (&p.error, p.current) {
        (Some(e), _) => format!(" preview: not a pattern: {e} "),
        (None, Some(i)) => format!(" preview: match {} of {} (n, N) ", i + 1, p.matches.len()),
        (None, None) if !p.query.is_empty() => " preview: no match ".into(),
        (None, None) => " preview (/ searches, Esc closes) ".into(),
    };
    frame.render_widget(
        Paragraph::new(lines).block(Block::new().borders(Borders::LEFT).title(clean(&title))),
        area,
    );
}

/// The pane right of the list: the row's detail, or a message's preview.
fn side(frame: &mut Frame<'_>, area: Rect, screen: &Screen) {
    if let Some(p) = &screen.preview {
        preview(frame, area, p);
    } else if let Some(pairs) = &screen.detail {
        let text: Vec<Line<'_>> = pairs
            .iter()
            .map(|(k, v)| Line::from(format!("{k}: {}", clean(v))))
            .collect();
        frame.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: false }).block(
                Block::new()
                    .borders(Borders::LEFT)
                    .title(" detail (Esc closes) "),
            ),
            area,
        );
    }
}

/// The Messages tab's counts per message type (C6), under the list.
fn type_counts(frame: &mut Frame<'_>, area: Rect, t: &crate::tables::Table) {
    let rows = t.rows.iter().map(|r| Row::new(r.iter().map(|c| clean(c))));
    let widths = [
        Constraint::Length(32),
        Constraint::Length(10),
        Constraint::Length(8),
        Constraint::Length(10),
    ];
    frame.render_widget(
        Table::new(rows, widths)
            .header(Row::new(t.columns.clone()).style(Style::new().add_modifier(Modifier::BOLD)))
            .block(
                Block::new()
                    .borders(Borders::TOP)
                    .title(" per message type "),
            ),
        area,
    );
}

/// Draw `screen` into `frame`, returning where things went.
pub fn draw(frame: &mut Frame<'_>, screen: &Screen) -> Regions {
    let area = frame.area();
    let spark = !screen.history.is_empty();
    let types = u16::try_from(screen.types.rows.len().min(4)).unwrap_or(0);
    let messages = screen.tab == Some(Tab::Messages);
    let [top, health, tabs, filter, status, body, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(messages)),
        Constraint::Min(2),
        Constraint::Length(if spark {
            3
        } else if types > 0 {
            types + 2
        } else {
            0
        }),
    ])
    .areas(area);
    let ranges = bars(frame, screen, [top, health, tabs, filter]);
    if messages {
        frame.render_widget(Paragraph::new(clean(&screen.messages)), status);
    }
    let (list, detail) = if screen.detail.is_some() || screen.preview.is_some() {
        let [l, d] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
            .areas(body);
        (l, Some(d))
    } else {
        (body, None)
    };
    let w = widths(screen, list.width);
    let header = screen.table.columns.iter().enumerate().map(|(i, name)| {
        let mark = match screen.sort {
            Some((c, false)) if c == i => " ^",
            Some((c, true)) if c == i => " v",
            _ => "",
        };
        format!("{name}{mark}")
    });
    let header_ranges = column_ranges(list.x, &w);
    let rows_visible = list.height.saturating_sub(1);
    let rows = screen
        .table
        .rows
        .iter()
        .enumerate()
        .skip(screen.offset)
        .take(usize::from(rows_visible))
        .map(|(i, row)| {
            let hits = screen.hits.get(i);
            let r = Row::new(
                row.iter()
                    .enumerate()
                    .map(|(c, t)| cell(t, hits.and_then(|h| h.get(c)))),
            );
            if Some(i) == screen.selected {
                r.style(Style::new().add_modifier(Modifier::REVERSED))
            } else {
                r
            }
        });
    frame.render_widget(
        Table::new(rows, w.iter().map(|&x| Constraint::Length(x)))
            .header(Row::new(header).style(Style::new().add_modifier(Modifier::BOLD)))
            .column_spacing(1),
        list,
    );
    if let Some(area) = detail {
        side(frame, area, screen);
    }
    if types > 0 && !spark {
        type_counts(frame, bottom, &screen.types);
    }
    if spark {
        frame.render_widget(
            Sparkline::default()
                .block(
                    Block::new()
                        .borders(Borders::TOP)
                        .title(" change per read, selected counter "),
                )
                .data(&screen.history),
            bottom,
        );
    }
    if screen.help {
        help(frame, area);
    }
    if let Some(p) = &screen.picker {
        picker(frame, area, p);
    }
    Regions {
        tabs: (tabs.y, ranges),
        header: (list.y, header_ranges),
        body: (list.y + 1, rows_visible),
        list: (list.x, list.x.saturating_add(list.width)),
        modal: screen.help || screen.picker.is_some(),
    }
}

/// The history picker (spec 8.8): the filter, then one line per entry, the
/// selected one reversed and the filter's matches underlined.
fn picker(frame: &mut Frame<'_>, area: Rect, p: &crate::monitor::Picker) {
    let mut lines = vec![Line::from(format!("/{}_", clean(&p.filter)))];
    if p.table.rows.is_empty() {
        lines.push(Line::from("(nothing remembered matches)"));
    }
    let room = usize::from(area.height.saturating_sub(4)).max(1);
    let first = p.selected.saturating_sub(room.saturating_sub(1));
    for (i, row) in p.table.rows.iter().enumerate().skip(first).take(room) {
        let hits = p.hits.get(i);
        let mut spans = Vec::new();
        for (c, text) in row.iter().take(4).enumerate() {
            if c > 0 {
                spans.push(Span::raw("  "));
            }
            spans.extend(cell(text, hits.and_then(|h| h.get(c))).spans);
        }
        let line = Line::from(spans);
        lines.push(if i == p.selected {
            line.style(Style::new().add_modifier(Modifier::REVERSED))
        } else {
            line
        });
    }
    let width = area.width.min(100).max(area.width.min(40));
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height);
    let popup = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::new()
                .borders(Borders::ALL)
                .title(" history: type to filter, Enter opens, Esc closes "),
        ),
        popup,
    );
}

/// The status, health, tab and filter lines; returns each tab's column range.
fn bars(
    frame: &mut Frame<'_>,
    screen: &Screen,
    [top, health, tabs, filter]: [Rect; 4],
) -> Vec<(u16, u16)> {
    let paused = if screen.paused { "  [PAUSED]" } else { "" };
    let receiver = if screen.mode.receiver() {
        "  [LIVE RECEIVER]"
    } else {
        ""
    };
    frame.render_widget(
        // The read-only, receiver and paused marks first, so a narrow
        // terminal keeps them.
        Paragraph::new(format!(
            "ergo-aeron  [READ ONLY]{receiver}{paused}  {}",
            clean(&screen.status)
        )),
        top,
    );
    let first = screen.health.reasons.first().map_or("", String::as_str);
    let others = screen.health.reasons.len().saturating_sub(1);
    let tail = if others > 0 {
        format!("  (+{others} more: `ergo-aeron health`)")
    } else {
        String::new()
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                screen.health.verdict.to_string(),
                verdict_style(screen.health.verdict),
            ),
            Span::raw(format!("  {}{tail}", clean(first))),
        ])),
        health,
    );
    let mut spans = Vec::new();
    let mut ranges = Vec::new();
    let mut x = tabs.x;
    for info in &TABS {
        let title = format!(" {} ", info.title);
        let width = u16::try_from(title.chars().count()).unwrap_or(0);
        let style = if Some(info.tab) == screen.tab {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Style::new()
        };
        ranges.push((x, x + width));
        x += width + 1;
        spans.push(Span::styled(title, style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), tabs);
    let filter_text = match (&screen.preview, screen.editing) {
        (Some(p), true) => format!("preview /{}_", clean(&p.query)),
        (None, true) => format!("/{}_", clean(&screen.filter)),
        _ if screen.filter.is_empty() => {
            "? help   / filter   Space pause   m mark   s sort   q quit".into()
        }
        _ => format!("/{}   (Esc clears)", clean(&screen.filter)),
    };
    frame.render_widget(Paragraph::new(filter_text), filter);
    ranges
}

fn column_ranges(start: u16, widths: &[u16]) -> Vec<(u16, u16)> {
    let mut x = start;
    widths
        .iter()
        .map(|&w| {
            let r = (x, x + w);
            x += w + 1;
            r
        })
        .collect()
}

fn help(frame: &mut Frame<'_>, area: Rect) {
    let lines: Vec<Line<'_>> = KEYS
        .iter()
        .map(|b| {
            let vim: Vec<String> = b
                .vim
                .iter()
                .map(|seq| seq.iter().map(|k| k.name()).collect::<String>())
                .collect();
            let plain: Vec<String> = b.plain.iter().map(|k| k.name()).collect();
            Line::from(format!(
                "{:<10} {:<16} {}",
                vim.join(" "),
                plain.join(" "),
                b.help
            ))
        })
        .chain([
            Line::from(""),
            Line::from("Mouse: click a tab, a row or a column header; wheel scrolls."),
        ])
        .collect();
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height);
    let longest = lines.iter().map(Line::width).max().unwrap_or(0);
    let width = u16::try_from(longest + 2)
        .unwrap_or(u16::MAX)
        .min(area.width);
    let popup = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::new()
                .borders(Borders::ALL)
                .title(" keys: vim  plain  action "),
        ),
        popup,
    );
}

/// Open a passive tap on `stream` (and `session`) for the Messages tab, on
/// its own reader thread; a stream that cannot be tapped is shown there.
fn tap(dir: &Path, monitor: &mut Monitor, stream: i32, session: Option<i32>) -> Option<Feed> {
    let opened = read(dir, now_ms())
        .map_err(|e| e.to_string())
        .and_then(|s| {
            Tap::open(dir, &s, stream, session, Start::Retained).map_err(|e| e.to_string())
        });
    match opened {
        Ok(t) => {
            monitor.tapped(t.label().to_owned());
            Some(Feed::spawn(t))
        }
        Err(why) => {
            monitor.tapped(format!("stream {stream}"));
            monitor.tap_failed(why);
            None
        }
    }
}

/// What the Messages tab opens: at start, from the Streams tab or from
/// history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Open {
    /// A stream of the attached driver, read passively: stream, session.
    Stream(i32, Option<i32>),
    /// Embedded mode: a channel joined through the tool's own driver.
    Channel {
        /// The channel URI as typed (guarded when joined).
        uri: String,
        /// The stream id.
        stream: i32,
        /// One publisher's session id, if picked.
        session: Option<i32>,
    },
}

/// How the terminal UI runs.
#[derive(Debug)]
pub struct Session<'a> {
    /// The driver whose files the tabs read (the tool's own in embedded
    /// mode unless `--aeron-dir` names another).
    pub dir: &'a Path,
    /// Embedded mode: the tool's own driver, which viewers join through.
    pub embedded: Option<&'a Path>,
    /// Time between reads.
    pub interval: Duration,
    /// What the Messages tab opens on at start.
    pub open: Option<Open>,
    /// The schema sources loaded.
    pub schemas: Vec<String>,
    /// Where opened streams, channels and schemas are remembered.
    pub history: &'a mut History,
}

/// Run the terminal UI until the user quits (or the process is
/// interrupted). The terminal is restored on every exit.
///
/// # Errors
///
/// A terminal I/O error.
pub fn run(session: Session<'_>, monitor: Monitor) -> io::Result<()> {
    let mut terminal = ratatui::init();
    let result = execute!(io::stdout(), EnableMouseCapture)
        .and_then(|()| event_loop(&mut terminal, session, monitor));
    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

/// Open `what` on the Messages tab and remember it with the schemas loaded.
fn open(s: &mut Session<'_>, monitor: &mut Monitor, what: &Open) -> Option<Feed> {
    if let Some(at) = TABS.iter().position(|t| t.tab == Tab::Messages) {
        monitor.apply(Action::SelectTab(at));
    }
    let (kind, value, stream, feed) = match what {
        Open::Stream(n, session) => (
            Kind::Stream,
            s.dir.display().to_string(),
            *n,
            tap(s.dir, monitor, *n, *session),
        ),
        Open::Channel {
            uri,
            stream,
            session,
        } => {
            let Some(dir) = s.embedded else {
                monitor.tapped(format!("stream {stream}"));
                monitor.tap_failed(
                    "a channel is joined in embedded mode only: start with --embedded".into(),
                );
                return None;
            };
            let feed = Feed::viewer(dir, uri, *stream, *session);
            monitor.tapped(feed.label().to_owned());
            (Kind::Channel, uri.clone(), *stream, Some(feed))
        }
    };
    if feed.is_some() {
        s.history.remember(Entry {
            kind,
            value,
            stream: Some(stream),
            schemas: s.schemas.clone(),
            at_ms: now_ms(),
        });
        s.history.save();
    }
    feed
}

/// Load the schema sources `more` as well. Files and directories only: a
/// URL is fetched before the screen opens, never while it is drawn.
fn load(s: &mut Session<'_>, monitor: &mut Monitor, more: &[String]) {
    let mut sources = s.schemas.clone();
    let mut gone = Vec::new();
    for m in more {
        if crate::history::missing(m) {
            gone.push(m.clone());
        } else if !sources.contains(m) {
            sources.push(m.clone());
        }
    }
    if !gone.is_empty() {
        monitor.note(format!("missing, skipped: {}", gone.join(" ")));
    }
    if sources.len() == s.schemas.len() {
        return;
    }
    // shortcut: a rebuild reloads every source, so with a URL among them it
    // would fetch while the screen is up; refused until fetched schemas are cached.
    if sources.iter().any(|x| x.contains("://")) {
        monitor.note("schemas from a URL load only at start: --schema URL".into());
        return;
    }
    match crate::cli::catalogue(&sources) {
        Ok(Some(catalogue)) => {
            monitor.set_schemas(catalogue);
            for m in &sources[s.schemas.len()..] {
                s.history.remember(Entry {
                    kind: Kind::Schema,
                    value: m.clone(),
                    stream: None,
                    schemas: Vec::new(),
                    at_ms: now_ms(),
                });
            }
            s.history.save();
            monitor.note(format!("schemas loaded: {}", sources.join(" ")));
            s.schemas = sources;
        }
        Ok(None) => {}
        Err(e) => monitor.note(e),
    }
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    mut s: Session<'_>,
    mut monitor: Monitor,
) -> io::Result<()> {
    let mut next_read = Instant::now();
    let mut regions = Regions::default();
    let start = s.open.take();
    let mut feed = start.and_then(|what| open(&mut s, &mut monitor, &what));
    while !monitor.quit() && !crate::embedded::interrupted() {
        if Instant::now() >= next_read {
            monitor.poll(s.dir);
            next_read = Instant::now() + s.interval;
        }
        if let Some((n, session)) = monitor.take_tap_request() {
            // The old reader thread stops when its feed drops.
            drop(feed.take());
            feed = open(&mut s, &mut monitor, &Open::Stream(n, Some(session)));
        }
        if let Some(e) = monitor.take_pick() {
            match e.kind {
                Kind::Schema => load(&mut s, &mut monitor, &[e.value]),
                Kind::Stream | Kind::Channel => {
                    load(&mut s, &mut monitor, &e.schemas);
                    let stream = e.stream.unwrap_or_default();
                    let what = if e.kind == Kind::Stream {
                        Open::Stream(stream, None)
                    } else {
                        Open::Channel {
                            uri: e.value,
                            stream,
                            session: None,
                        }
                    };
                    drop(feed.take());
                    feed = open(&mut s, &mut monitor, &what);
                }
                Kind::AeronDir => {}
            }
        }
        if let Some(f) = &feed {
            let mut stopped = false;
            // One take per frame drawn: the list is rebuilt once, not per batch.
            let mut all = crate::tap::Batch::default();
            for got in f.drain() {
                match got {
                    Ok(b) => {
                        all.messages.extend(b.messages);
                        all.skipped += b.skipped;
                        all.broken += b.broken;
                        all.dropped += b.dropped;
                        all.left.extend(b.left);
                    }
                    Err(e) => {
                        monitor.tap_failed(e.to_string());
                        stopped = true;
                    }
                }
            }
            if !all.is_empty() {
                monitor.take(all, now_ms());
            }
            if stopped {
                feed = None;
            }
        }
        terminal.draw(|f| {
            regions = draw(f, &monitor.screen());
        })?;
        monitor.set_page(usize::from(regions.body.1));
        // A tapped stream is drawn ten times a second, the rest four.
        let tick = if feed.is_some() { 100 } else { 250 };
        let wait = next_read
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(tick));
        if event::poll(wait)? {
            match event::read()? {
                Event::Key(k)
                    if k.code == KeyCode::Char('c')
                        && k.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    break;
                }
                Event::Key(k) => {
                    if let Some(key) = key(&k) {
                        monitor.key(key);
                    }
                }
                Event::Mouse(m) => {
                    if let Some(action) = regions.mouse(m) {
                        monitor.apply(action);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
