//! The terminal UI: turns terminal events into the core's keys and actions,
//! and draws [`Screen`]. No selection, filter or sort logic lives here.

use std::fmt::Write as _;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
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

use crate::archive::ArchiveFeed;
use crate::archive::replay::{MAX_TAIL, REPLAY_TAIL, ReplayFrom, Wanted};
use crate::history::{Entry, History, Kind};
use crate::keys::{Hint, Key};
use crate::monitor::{Action, MATCH_LIMIT, Monitor, PickKind, Posture, Preview, Screen};
use crate::snapshot::{now_ms, read};
use crate::style::{Icon, Look, Role, cell_role, decoded_roles, row_look, verdict_look};
use crate::tables::{TABS, Tab, clean, columns, printable};
use crate::tap::{Closing, Feed, Start, Tap, TapRequest};
use crate::writer::{InFlight, View};

/// Where things were drawn, for mouse hit-testing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Regions {
    /// Screen row of the tab bar, and each tab's column range.
    pub tabs: (u16, Vec<(u16, u16)>),
    /// Each drawn tab's index in [`TABS`] (hidden archive tabs are not drawn).
    pub tab_ids: Vec<usize>,
    /// Screen row of the table header, and each column's range.
    pub header: (u16, Vec<(u16, u16)>),
    /// The table body: first screen row and number of rows.
    pub body: (u16, u16),
    /// The list's column range (the detail pane sits to its right).
    pub list: (u16, u16),
    /// Help covers the screen: clicks select nothing.
    pub modal: bool,
    /// Lines of help the popup could not show at once.
    pub help_max: usize,
    /// Mouse capture is off: an event still buffered does nothing.
    pub mouse_off: bool,
}

const fn inside(x: u16, (from, to): (u16, u16)) -> bool {
    x >= from && x < to
}

impl Regions {
    /// The action a mouse event stands for. A click on the body gives the
    /// row on screen; [`Monitor::apply`] adds the scroll offset.
    #[must_use]
    pub fn mouse(&self, m: MouseEvent) -> Option<Action> {
        if self.mouse_off {
            return None;
        }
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
                        .and_then(|at| self.tab_ids.get(at).copied())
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

/// Chars past what is drawn that are still read, so a field name the edge
/// cuts keeps its colour.
const EDGE: usize = 64;

/// The chars of `text` that fill `room` columns, as printed, each with its
/// index in `text`. Zero-width ones are left out: they are never drawn, and
/// they take no room from what follows them.
fn drawn(text: &str, room: usize) -> Vec<(usize, char)> {
    let mut used = 0;
    // The list drops a halfwidth voiced mark, which the pane gives a column:
    // `room` of them cost nothing, so kana still reaches a list cell's edge.
    let mut free = room;
    text.chars()
        .map(printable)
        .enumerate()
        .filter(|&(_, c)| columns(c) > 0)
        .take_while(|&(_, c)| {
            let fits = used < room;
            if matches!(c, '\u{ff9e}' | '\u{ff9f}') && free > 0 {
                free -= 1;
            } else {
                used += columns(c);
            }
            fits
        })
        .collect()
}

/// One cell: its characters in `base`, each char's role over it when the
/// cell is a decoded message (`look` set), the filter's matches in bold
/// yellow. Only what `width` columns can show is read.
fn cell(
    text: &str,
    hits: Option<&Vec<usize>>,
    base: Style,
    look: Option<Look>,
    width: u16,
) -> Line<'static> {
    let hit = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let shown = drawn(text, usize::from(width) + EDGE);
    let text: String = shown.iter().map(|&(_, c)| c).collect();
    let roles = look.map(|_| decoded_roles(&text)).unwrap_or_default();
    Line::from(
        shown
            .into_iter()
            .enumerate()
            .map(|(at, (i, c))| {
                // The positions are in order.
                let style = if hits.is_some_and(|h| h.binary_search(&i).is_ok()) {
                    hit
                } else {
                    match (look, roles.get(at)) {
                        (Some(look), Some(&role)) => base.patch(look.style(role)),
                        _ => base,
                    }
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
                .map(|s| s.chars().take(60).count())
                .chain([c.chars().count() + 2])
                .max()
                .unwrap_or(0);
            u16::try_from(widest.min(60)).unwrap_or(60)
        })
        .collect();
    // What says which row is which stays whole on a narrow screen: the
    // stream, its alias and a client's first id (the name after it is cut).
    let floor: Vec<u16> = t
        .columns
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            if !matches!(
                c,
                "stream" | "alias" | "writer" | "readers" | "publisher" | "subscribers"
            ) {
                return 0;
            }
            let id = t
                .rows
                .iter()
                .filter_map(|r| r.get(i)?.split([' ', ',']).next())
                .map(|id| id.chars().count().min(12))
                .max();
            u16::try_from(id.unwrap_or(0)).unwrap_or(0)
        })
        .collect();
    let gaps = u16::try_from(natural.len().saturating_sub(1)).unwrap_or(u16::MAX);
    let room = total.saturating_sub(gaps);
    // Headers are cut before what is under them, when the data alone fits: a
    // position cut short reads as a smaller one.
    let data: Vec<u16> = (0..t.columns.len())
        .map(|i| {
            let widest = t.rows.iter().filter_map(|r| r.get(i));
            let widest = widest.map(|s| s.chars().take(16).count()).max();
            u16::try_from(widest.unwrap_or(0)).unwrap_or(0)
        })
        .zip(&floor)
        .map(|(d, &f)| d.max(f))
        .collect();
    let floor = if data.iter().map(|&d| u32::from(d)).sum::<u32>() <= u32::from(room) {
        data
    } else {
        floor
    };
    let cut = |cap: u16| {
        natural
            .iter()
            .zip(&floor)
            .map(move |(&n, &f)| n.min(cap.max(f)))
    };
    let fits = |cap: u16| cut(cap).map(u32::from).sum::<u32>() <= u32::from(room);
    // The largest cap that fits; 0 when not even one cell per column fits.
    let cap = (0..=60u16).rev().find(|&c| fits(c)).unwrap_or(0);
    let mut w: Vec<u16> = cut(cap).collect();
    let used: u16 = w.iter().sum();
    if let Some(last) = w.last_mut() {
        *last += room.saturating_sub(used);
    }
    w
}

/// The preview's lines that can be on an `area` this big, from its scroll
/// offset: every match marked and the current one reversed, each char in its
/// role.
fn preview_text(p: &Preview, area: Rect, look: Look, zoomed: bool) -> Vec<Line<'static>> {
    let hit = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let width = usize::from(area.width);
    // Wrapped, the lines share the pane's columns; else each is cut at its
    // edge. `area` holds the border and title too, which is more than the
    // blanks a wrap drops.
    let mut room = width * usize::from(area.height);
    p.lines
        .iter()
        .enumerate()
        .skip(p.scroll)
        // Only what can be on screen: each line takes a row at least.
        .take(usize::from(area.height))
        .map_while(|(n, text)| {
            if room == 0 {
                return None;
            }
            let shown = drawn(text, if zoomed { room } else { width } + EDGE);
            if zoomed {
                let used: usize = shown.iter().map(|&(_, c)| columns(c)).sum();
                room = room.saturating_sub(used.max(width));
            }
            // This line's matches are in order, from `next` on.
            let mut next = p.matches.partition_point(|m| m.0 < n);
            let text: String = shown.iter().map(|&(_, c)| c).collect();
            let roles = decoded_roles(&text);
            Some(Line::from(
                shown
                    .into_iter()
                    .enumerate()
                    .map(|(at, (i, c))| {
                        while p.matches.get(next).is_some_and(|m| m.0 == n && m.2 <= i) {
                            next += 1;
                        }
                        let style = if p.matches.get(next).is_some_and(|m| m.0 == n && m.1 <= i) {
                            if p.current == Some(next) {
                                hit.add_modifier(Modifier::REVERSED)
                            } else {
                                hit
                            }
                        } else {
                            roles
                                .get(at)
                                .map_or_else(Style::new, |&role| look.style(role))
                        };
                        Span::styled(c.to_string(), style)
                    })
                    .collect::<Vec<_>>(),
            ))
        })
        .collect()
}

/// The preview pane. Full screen (`zoomed`), long lines wrap.
fn preview(frame: &mut Frame<'_>, area: Rect, p: &Preview, look: Look, zoomed: bool) {
    let lines = preview_text(p, area, look, zoomed);
    let title = match (&p.error, p.current) {
        (Some(e), _) => format!(" preview: not a pattern: {e} "),
        (None, Some(i)) => {
            let found = p.matches.len();
            // The search stops at its limit: there may be more.
            let more = if found >= MATCH_LIMIT { "+" } else { "" };
            format!(" preview: match {} of {found}{more} (n, N) ", i + 1)
        }
        (None, None) if !p.query.is_empty() => " preview: no match ".into(),
        (None, None) if zoomed => {
            " preview (/ searches, y copies, z or Esc: back to the list) ".into()
        }
        (None, None) => " preview (/ searches, z full screen, y copies, Esc closes) ".into(),
    };
    let pane =
        Paragraph::new(lines).block(Block::new().borders(Borders::LEFT).title(clean(&title)));
    let pane = if zoomed {
        pane.wrap(Wrap { trim: false })
    } else {
        pane
    };
    frame.render_widget(pane, area);
}

/// The pane right of the list: the row's detail, or a message's preview.
fn side(frame: &mut Frame<'_>, area: Rect, screen: &Screen, look: Look) {
    if let Some(p) = &screen.preview {
        preview(frame, area, p, look, false);
    } else if let Some(pairs) = &screen.detail {
        let text: Vec<Line<'_>> = pairs
            .iter()
            .map(|(k, v)| {
                // An unlabelled value continues the one above.
                if k.is_empty() {
                    return Line::from(format!("  {}", clean(v)));
                }
                Line::from(vec![
                    Span::styled(format!("{k}:"), look.style(Role::Id)),
                    Span::raw(format!(" {}", clean(v))),
                ])
            })
            .collect();
        // A stream's log facts stay on screen when the detail is taller
        // than the pane; the whole of it is still there to scroll to.
        let summary = log_summary(pairs);
        // The border takes a column, and word wrapping wastes some more.
        let width = usize::from(area.width.saturating_sub(8)).max(1);
        let needed: usize = text.iter().map(|l| l.width().div_ceil(width).max(1)).sum();
        let pinned = !summary.is_empty() && needed >= usize::from(area.height);
        let rows = if pinned {
            u16::try_from(summary.len() + 1).unwrap_or(0)
        } else {
            0
        };
        let [main, foot] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(rows)]).areas(area);
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((u16::try_from(screen.detail_scroll).unwrap_or(u16::MAX), 0))
                .block(
                    Block::new()
                        .borders(Borders::LEFT)
                        .title(" detail (Esc closes) "),
                ),
            main,
        );
        if pinned {
            frame.render_widget(
                Paragraph::new(summary.into_iter().map(Line::from).collect::<Vec<_>>()).block(
                    Block::new()
                        .borders(Borders::LEFT | Borders::TOP)
                        .title(" log summary (] scrolls to all) "),
                ),
                foot,
            );
        }
    }
}

/// A stream detail's term length, MTU and term tail positions, short enough
/// for a narrow pane; empty for every other detail.
fn log_summary(pairs: &[(String, String)]) -> Vec<String> {
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let Some(term) = get("term length") else {
        return Vec::new();
    };
    let mut first = format!("term length: {}", clean(term));
    if let Some(mtu) = get("MTU") {
        let _ = write!(first, "  MTU: {}", clean(mtu));
    }
    let tails: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k.starts_with("tail "))
        .map(|(k, v)| {
            let position = v.rsplit_once(' ').map_or(v.as_str(), |(_, p)| p);
            format!("{k}: pos {}", clean(position))
        })
        .collect();
    std::iter::once(first)
        .chain(tails.chunks(2).map(|two| two.join("  ")))
        .collect()
}

/// The Messages tab's counts per message type (C6), under the list.
fn type_counts(frame: &mut Frame<'_>, area: Rect, t: &crate::tables::Table, look: Look) {
    let rows = t.rows.iter().map(|r| Row::new(r.iter().map(|c| clean(c))));
    let widths = [
        Constraint::Length(32),
        Constraint::Length(10),
        Constraint::Length(8),
        Constraint::Length(10),
    ];
    frame.render_widget(
        Table::new(rows, widths)
            .header(Row::new(t.columns.clone()).style(look.style(Role::Header)))
            .block(
                Block::new()
                    .borders(Borders::TOP)
                    .title(" per message type "),
            ),
        area,
    );
}

/// Each drawn tab's index in [`TABS`]: the tabs [`Screen::tabs`] shows.
fn drawn_tabs(screen: &Screen) -> Vec<usize> {
    TABS.iter()
        .enumerate()
        .filter(|(_, t)| screen.tabs.contains(&t.tab))
        .map(|(i, _)| i)
        .collect()
}

/// The screen's rows: top line, health, tabs, filter, the tab's status line
/// (Messages, the archive tabs, and Streams with archive streams to report),
/// body, and the sparkline or type counts.
fn rows(area: Rect, screen: &Screen) -> [Rect; 7] {
    let types = u16::try_from(screen.types.rows.len().min(4)).unwrap_or(0);
    // The control channel prompt says what it will do on this line.
    let status = screen.prompt.is_some()
        || matches!(
            screen.tab,
            Some(Tab::Messages | Tab::Recordings | Tab::Payload | Tab::ArchiveDir)
        )
        // Streams has one only when it has something to say.
        || (screen.tab == Some(Tab::Streams) && !screen.messages.is_empty());
    let bottom = if !screen.history.is_empty() {
        3
    } else if types > 0 {
        types + 2
    } else {
        0
    };
    Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(status) + u16::from(screen.clients.is_some())),
        Constraint::Min(2),
        Constraint::Length(bottom),
    ])
    .areas(area)
}

/// Draw `screen` into `frame` in colour with no icon column, returning where
/// things went: [`draw_with`] for the screen the book shows.
pub fn draw(frame: &mut Frame<'_>, screen: &Screen) -> Regions {
    draw_with(
        frame,
        screen,
        &Look {
            color: true,
            icons: None,
        },
    )
}

/// The visible rows of the list, each cell in its role, and, with `icons`,
/// the icon column's lines (a blank for the header first).
fn list_rows(
    screen: &Screen,
    look: Look,
    visible: u16,
    icons: bool,
    widths: &[u16],
) -> (Vec<Row<'static>>, Vec<Line<'static>>) {
    let selected = look.style(Role::Selected);
    let mut gutter = vec![Line::from("")];
    let rows = screen
        .table
        .rows
        .iter()
        .enumerate()
        .skip(screen.offset)
        .take(usize::from(visible))
        .map(|(i, row)| {
            let hits = screen.hits.get(i);
            let looked = screen
                .tab
                .and_then(|t| row_look(t, &screen.table.columns, row));
            let r = Row::new(row.iter().enumerate().map(|(c, t)| {
                let name = screen.table.columns.get(c).copied().unwrap_or("");
                let decoded = screen.tab.is_some_and(Tab::is_messages) && name == "decoded";
                cell(
                    t,
                    hits.and_then(|h| h.get(c)),
                    look.style(cell_role(name, looked)),
                    decoded.then_some(look),
                    widths.get(c).copied().unwrap_or(0),
                )
            }));
            if let (Some(set), true) = (look.icons, icons) {
                let (icon, role) = looked.map_or((None, Role::Plain), |l| (Some(l.icon), l.role));
                let text = icon.map_or_else(|| " ".repeat(set.width()), |i| set.cell(i));
                let line = Line::from(Span::styled(text, look.style(role)));
                gutter.push(if Some(i) == screen.selected {
                    line.style(selected)
                } else {
                    line
                });
            }
            if Some(i) == screen.selected {
                r.style(selected)
            } else {
                r
            }
        })
        .collect();
    (rows, gutter)
}

/// Draw `screen` into `frame` dressed by `look`.
///
/// Roles are colours, and a tab whose rows carry a status gets an icon column
/// left of the table, which moves the table right by its width and a space;
/// [`Regions`] follows.
pub fn draw_with(frame: &mut Frame<'_>, screen: &Screen, look: &Look) -> Regions {
    let area = frame.area();
    let spark = !screen.history.is_empty();
    let types = u16::try_from(screen.types.rows.len().min(4)).unwrap_or(0);
    let [top, health, tabs, filter, status, body, bottom] = rows(area, screen);
    let messages = status.height > 0;
    let ranges = bars(frame, screen, *look, [top, health, tabs, filter]);
    if screen.prompt.is_some() {
        let effect = "Enter attaches a client to the live driver and archive.";
        frame.render_widget(Paragraph::new(effect).style(look.style(Role::Warn)), status);
    } else if messages {
        let lines: Vec<Line<'_>> = std::iter::once(&screen.messages)
            .chain(&screen.clients)
            .map(|line| Line::from(clean(line)))
            .collect();
        frame.render_widget(Paragraph::new(lines), status);
    }
    if screen.zoomed
        && let Some(p) = &screen.preview
    {
        // The open preview on the whole body; the list is not drawn.
        preview(frame, body, p, *look, true);
        let (modal, help_max) = overlays(frame, screen, *look, area, body);
        return Regions {
            tabs: (tabs.y, ranges),
            tab_ids: drawn_tabs(screen),
            header: (body.y, Vec::new()),
            body: (body.y, body.height),
            list: (body.x, body.x),
            modal,
            help_max,
            mouse_off: !screen.mouse,
        };
    }
    let (list, detail) = if screen.detail.is_some() || screen.preview.is_some() {
        let [l, d] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
            .areas(body);
        (l, Some(d))
    } else {
        (body, None)
    };
    // The icon column, and a space, left of the table.
    let gutter = u16::try_from(look.gutter(screen.tab)).unwrap_or(0);
    let shift = if gutter > 0 { gutter + 1 } else { 0 }.min(list.width);
    let grid = Rect::new(list.x + shift, list.y, list.width - shift, list.height);
    let w = widths(screen, grid.width);
    let header = screen.table.columns.iter().enumerate().map(|(i, name)| {
        let mark = match screen.sort {
            Some((c, false)) if c == i => " ^",
            Some((c, true)) if c == i => " v",
            _ => "",
        };
        format!("{name}{mark}")
    });
    let header_ranges = column_ranges(grid.x, &w);
    let rows_visible = list.height.saturating_sub(1);
    let (rows, icons) = list_rows(screen, *look, rows_visible, gutter > 0, &w);
    if gutter > 0 {
        frame.render_widget(
            Paragraph::new(icons),
            Rect::new(list.x, list.y, gutter, list.height),
        );
    }
    frame.render_widget(
        Table::new(rows, w.iter().map(|&x| Constraint::Length(x)))
            .header(Row::new(header).style(look.style(Role::Header)))
            .column_spacing(1),
        grid,
    );
    if let Some(area) = detail {
        side(frame, area, screen, *look);
    }
    if types > 0 && !spark {
        type_counts(frame, bottom, &screen.types, *look);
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
    let (modal, help_max) = overlays(frame, screen, *look, area, body);
    Regions {
        tabs: (tabs.y, ranges),
        tab_ids: drawn_tabs(screen),
        header: (list.y, header_ranges),
        body: (list.y + 1, rows_visible),
        list: (list.x, list.x.saturating_add(list.width)),
        modal,
        help_max,
        mouse_off: !screen.mouse,
    }
}

/// What covers the list or the preview: the help, the history picker, the
/// writer. Returns whether one takes the clicks, and the help lines that do
/// not fit.
fn overlays(
    frame: &mut Frame<'_>,
    screen: &Screen,
    look: Look,
    area: Rect,
    body: Rect,
) -> (bool, usize) {
    let help_max = if screen.help {
        help(frame, area, screen)
    } else {
        0
    };
    if let Some(p) = &screen.picker {
        picker(frame, area, p);
    }
    if let Some(text) = &screen.popup {
        popup(frame, area, text, look);
    }
    if let Some(view) = &screen.writer {
        // Below the tab bar and filter line, so `[WRITE]` stays in sight.
        let below = Rect::new(
            area.x,
            body.y,
            area.width,
            area.bottom().saturating_sub(body.y),
        );
        crate::tui_writer::draw(frame, below, view, look);
    }
    let modal = screen.help
        || screen.popup.is_some()
        || screen.picker.is_some()
        || matches!(
            screen.writer,
            Some(View::Menu { .. } | View::Confirm { .. })
        );
    (modal, help_max)
}

/// Columns of the stream picker's longest cell: a long channel URI must not
/// push the clients' names off the box.
const PICKED_CELL: usize = 40;

/// The terminal columns `text` takes.
fn terminal_width(text: &str) -> usize {
    text.chars().map(columns).sum()
}

/// The longest start of `text` that takes at most `width` columns.
fn fit_columns(text: &str, width: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|&c| {
            used += columns(c);
            used <= width
        })
        .collect()
}

/// A picker: the filter, then one line per row, the selected one reversed and
/// the filter's matches underlined. The history shows kind, value, stream and
/// schemas (spec 8.8); the streams every column, under their names.
fn picker(frame: &mut Frame<'_>, area: Rect, p: &crate::monitor::Picker) {
    let (title, empty, shown) = match p.kind {
        PickKind::History => (
            " history: type to filter, Enter opens, Esc closes ",
            "(nothing remembered matches)",
            4,
        ),
        PickKind::Streams => (
            " streams: type to filter, Enter taps, Esc closes ",
            "(no stream matches)",
            p.table.columns.len(),
        ),
    };
    // The streams' columns line up; the history's cells follow each other.
    let widths: Vec<usize> = if p.kind == PickKind::Streams {
        p.table
            .columns
            .iter()
            .enumerate()
            .map(|(c, name)| {
                let longest = p.table.rows.iter().filter_map(|row| row.get(c));
                longest
                    .map(|v| terminal_width(v).min(PICKED_CELL))
                    .fold(name.len(), usize::max)
            })
            .collect()
    } else {
        Vec::new()
    };
    let notice = p.hidden_notice();
    let reserved = 5 + u16::from(notice.is_some());
    let mut lines: Vec<_> = notice.into_iter().map(Line::from).collect();
    lines.push(Line::from(format!("/{}_", clean(&p.filter))));
    if p.table.rows.is_empty() {
        lines.push(Line::from(empty));
    } else if !widths.is_empty() {
        let names = p.table.columns.iter().zip(&widths);
        let names: Vec<String> = names.map(|(n, &w)| format!("{n:<w$}")).collect();
        lines.push(Line::from(names.join("  ")));
    }
    let room = usize::from(area.height.saturating_sub(reserved)).max(1);
    let first = p.selected.saturating_sub(room.saturating_sub(1));
    for (i, row) in p.table.rows.iter().enumerate().skip(first).take(room) {
        let hits = p.hits.get(i);
        let mut spans = Vec::new();
        for (c, text) in row.iter().take(shown).enumerate() {
            if c > 0 {
                spans.push(Span::raw("  "));
            }
            let hits = hits.and_then(|h| h.get(c));
            if let Some(&width) = widths.get(c) {
                let text = fit_columns(text, width);
                let pad = width.saturating_sub(terminal_width(&text));
                spans.extend(cell(&text, hits, Style::new(), None, area.width).spans);
                spans.push(Span::raw(" ".repeat(pad)));
            } else {
                spans.extend(cell(text, hits, Style::new(), None, area.width).spans);
            }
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
        Paragraph::new(lines).block(Block::new().borders(Borders::ALL).title(title)),
        popup,
    );
}

/// What the filter line adds when the filter is not a regular expression.
const fn literal_note(screen: &Screen) -> &'static str {
    if screen.filter_literal {
        "   (not a pattern: matched as written)"
    } else {
        ""
    }
}

/// The safe mark's style: white on red when production marked the run (bold
/// and reversed without colour), the warning colour otherwise.
fn safe_style(look: Look, production: bool) -> Style {
    match (production, look.color) {
        (true, true) => Style::new()
            .fg(Color::White)
            .bg(Color::Red)
            .add_modifier(Modifier::BOLD),
        (true, false) => Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED),
        (false, _) => look.style(Role::Warn).add_modifier(Modifier::BOLD),
    }
}

/// `text` broken into lines of at most `width` characters, at spaces.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// A box in the middle of the screen that has the keys: a safe-mode refusal
/// or the production warning before a tap.
fn popup(frame: &mut Frame<'_>, area: Rect, text: &str, look: Look) {
    let width = area.width.saturating_sub(2).clamp(10, 76);
    // The text is the tool's own, its variable parts cleaned where they come in.
    let lines = wrap(text, usize::from(width.saturating_sub(2)));
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height);
    let at = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width.min(area.width),
        height,
    );
    frame.render_widget(Clear, at);
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>()).block(
            Block::new()
                .borders(Borders::ALL)
                .title(" safe mode ")
                .border_style(safe_style(look, true)),
        ),
        at,
    );
}

fn health_bar(frame: &mut Frame<'_>, screen: &Screen, look: Look, health: Rect) {
    let first = screen.health.reasons.first().map_or("", String::as_str);
    let others = screen.health.reasons.len().saturating_sub(1);
    let tail = if others > 0 {
        format!("  (+{others} more: `ergo-aeron-tools health`)")
    } else {
        String::new()
    };
    let (role, icon) = verdict_look(screen.health.verdict);
    let mut verdict = look.style(role);
    if role == Role::Error {
        verdict = verdict.add_modifier(Modifier::BOLD);
    }
    let mut line = Vec::new();
    if let Some(set) = look.icons {
        line.push(Span::styled(set.cell(icon), verdict));
        line.push(Span::raw(" "));
    }
    line.push(Span::styled(screen.health.verdict.to_string(), verdict));
    if !screen.partial.is_empty() {
        line.push(Span::styled("  [PARTIAL DATA]", look.style(Role::Warn)));
    }
    line.push(Span::raw(format!("  {}{tail}", clean(first))));
    frame.render_widget(Paragraph::new(Line::from(line)), health);
}

fn status_bar(frame: &mut Frame<'_>, screen: &Screen, look: Look, top: Rect) {
    // A mark's text, with its icon in front when icons are on.
    let mark = |icon: Icon, text: &str| {
        look.icons.map_or_else(
            || format!("  {text}"),
            |set| format!("  {} {text}", set.cell(icon).trim_end()),
        )
    };
    // The top line with the mode mark `posture`: the read-only, client,
    // receiver and paused marks come first, so a narrow terminal keeps them.
    let head = |posture: &str| {
        let mut head = vec![
            Span::styled("ergo-aeron-tools", look.style(Role::Header)),
            Span::raw("  "),
        ];
        if let Some(age) = screen.snapshot_age {
            head.push(Span::styled(
                format!("SNAPSHOT {age}s  "),
                look.style(Role::Header),
            ));
        }
        // Safe mode first, at the left, so a narrow terminal keeps it.
        if let Some(safe) = &screen.safe {
            head.push(Span::styled(
                safe.mark.clone(),
                safe_style(look, safe.production),
            ));
            head.push(Span::styled(" (? why)  ", look.style(Role::Dim)));
        }
        head.push(if screen.write {
            Span::styled("[WRITE]", look.style(Role::Warn))
        } else {
            Span::styled("[READ ONLY]", look.style(Role::Ok))
        });
        // The mode mark, always: in words as well as colour.
        head.push(match screen.posture {
            Posture::Passive => Span::styled(format!("  {posture}"), look.style(Role::Ok)),
            Posture::Client { .. } => {
                Span::styled(mark(Icon::Live, posture), look.style(Role::Warn))
            }
            Posture::Embedded | Posture::EmbeddedClient { .. } => Span::styled(
                mark(Icon::Live, posture),
                look.style(Role::Error).add_modifier(Modifier::BOLD),
            ),
        });
        if screen.paused {
            head.push(Span::styled(
                mark(Icon::Paused, "[PAUSED]"),
                look.style(Role::Warn),
            ));
        }
        if !screen.mouse {
            head.push(Span::styled(
                "  [MOUSE OFF: select text; M turns it on]",
                look.style(Role::Warn),
            ));
        }
        head.push(Span::styled(
            format!("  {}", clean(&screen.status)),
            look.style(Role::Dim),
        ));
        Line::from(head)
    };
    // The mark in words when the whole line fits, else short, so the
    // driver's pid and heartbeat (liveness) stay on a narrow terminal.
    let line = head(&screen.posture.mark());
    let line = if line.width() > usize::from(top.width) {
        head(&screen.posture.short())
    } else {
        line
    };
    frame.render_widget(Paragraph::new(line), top);
}

/// The status, health, tab and filter lines; returns each tab's column range.
fn bars(
    frame: &mut Frame<'_>,
    screen: &Screen,
    look: Look,
    [top, health, tabs, filter]: [Rect; 4],
) -> Vec<(u16, u16)> {
    status_bar(frame, screen, look, top);
    health_bar(frame, screen, look, health);
    let mut spans = Vec::new();
    let mut ranges = Vec::new();
    let mut x = tabs.x;
    for info in TABS.iter().filter(|t| screen.tabs.contains(&t.tab)) {
        let title = format!(" {} ", info.title);
        let width = u16::try_from(title.chars().count()).unwrap_or(0);
        let style = if Some(info.tab) == screen.tab {
            look.style(Role::Selected)
        } else {
            Style::new()
        };
        ranges.push((x, x + width));
        x += width + 1;
        spans.push(Span::styled(title, style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), tabs);
    let (filter_text, filter_style) = filter_line(screen, look, usize::from(filter.width));
    frame.render_widget(Paragraph::new(filter_text).style(filter_style), filter);
    ranges
}

/// The hints that fit `width` columns, in order, each two spaces apart.
fn hint_text(hints: &[Hint], width: usize) -> String {
    let mut line = String::new();
    for hint in hints {
        let one = format!("{} {}", hint.key.name(), hint.does);
        let gap = if line.is_empty() { "" } else { "  " };
        if line.len() + gap.len() + one.len() > width {
            break;
        }
        line.push_str(gap);
        line.push_str(&one);
    }
    line
}

/// The filter line's text and style: the prompt, the filter being typed or
/// kept, and the keys that do something now.
fn filter_line(screen: &Screen, look: Look, width: usize) -> (String, Style) {
    match (&screen.preview, screen.editing) {
        _ if screen.prompt.is_some() => (
            format!(
                "control channel: {}_   (Enter connects, Esc cancels)",
                screen.prompt.as_deref().unwrap_or_default()
            ),
            Style::new(),
        ),
        (Some(p), true) => (format!("preview /{}_", clean(&p.query)), Style::new()),
        (None, true) => (
            format!("/{}_{}", clean(&screen.filter), literal_note(screen)),
            Style::new(),
        ),
        _ if screen.filter.is_empty() => (hint_text(&screen.hints, width), look.style(Role::Dim)),
        _ => {
            let kept = format!("/{}{}", clean(&screen.filter), literal_note(screen));
            let used = Line::from(kept.as_str()).width() + 2;
            let hints = hint_text(&screen.hints, width.saturating_sub(used));
            (format!("{kept}  {hints}"), Style::new())
        }
    }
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

/// The help from `screen.help_scroll` lines down: the mode and how to move
/// between modes, safe mode, then the keys of the shown tab ([`crate::help`]);
/// returns the most it can scroll.
fn help(frame: &mut Frame<'_>, area: Rect, screen: &Screen) -> usize {
    let (scroll, safe) = (screen.help_scroll, screen.safe.as_ref());
    let tab = screen.tab.unwrap_or(Tab::Counters);
    let title = TABS.iter().find(|t| t.tab == tab).map_or("", |t| t.title);
    let mode_style = match screen.posture {
        Posture::Passive => Style::new().fg(Color::Green),
        Posture::Client { .. } => Style::new().fg(Color::Yellow),
        Posture::Embedded | Posture::EmbeddedClient { .. } => {
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD)
        }
    };
    // Modes first, then safe mode: what is off, why, and how to override it.
    let lines: Vec<Line<'_>> = crate::help::modes(&screen.posture, safe.is_some())
        .into_iter()
        .enumerate()
        .flat_map(|(i, text)| {
            let style = if i == 0 { mode_style } else { Style::new() };
            wrap(&text, 74)
                .into_iter()
                .map(move |l| Line::from(Span::styled(l, style)))
        })
        .chain([Line::from("")])
        .chain(safe.into_iter().flat_map(|s| {
            let style = safe_style(Look::plain(), s.production);
            wrap(&format!("{} {}", s.mark, s.why), 74)
                .into_iter()
                .map(move |l| Line::from(Span::styled(l, style)))
                .chain([Line::from("")])
        }))
        .chain([Line::from(format!("Keys on the {title} tab:"))])
        .chain(
            crate::help::keys(tab)
                .iter()
                .map(|b| Line::from(crate::help::text(b))),
        )
        .chain([
            Line::from(""),
            Line::from("Mouse: click a tab, a row or a column header; wheel scrolls."),
            Line::from("Ctrl-C quits at once."),
            Line::from(
                "To select text with the mouse, M turns capture off (or start with --no-mouse).",
            ),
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
    let hidden = lines
        .len()
        .saturating_sub(usize::from(popup.height.saturating_sub(2)));
    let title = if hidden > 0 {
        " keys: vim  plain  action (Esc closes; j/k or wheel: scroll) "
    } else {
        " keys: vim  plain  action (Esc closes) "
    };
    let scroll = u16::try_from(scroll.min(hidden)).unwrap_or(u16::MAX);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((scroll, 0))
            .block(Block::new().borders(Borders::ALL).title(title)),
        popup,
    );
    hidden
}

/// Open a passive tap on `stream` (and `session`) for the Messages tab, on
/// its own reader thread; a stream that cannot be tapped is shown there.
fn tap(
    dir: &Path,
    monitor: &mut Monitor,
    stream: i32,
    session: Option<i32>,
    channel: Option<&str>,
) -> Option<Feed> {
    let start = if monitor.is_snapshot() {
        Start::Snapshot
    } else {
        Start::Retained
    };
    let opened = read(dir, now_ms())
        .map_err(|e| e.to_string())
        .and_then(|s| {
            Tap::open_matching(dir, &s, stream, session, channel, start).map_err(|e| e.to_string())
        });
    match opened {
        Ok(t) => {
            monitor.tapped(t.label().to_owned());
            let (stream_id, session_id) = t.ids();
            monitor.tapped_request(TapRequest {
                stream_id,
                session_id,
                channel: channel.map(str::to_owned),
            });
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
    /// A passive stream tap from a row selected in the terminal UI.
    Selected(TapRequest),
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
    /// The Recordings tab's archive (`--control`), reached through the
    /// `embedded` driver when there is one, else through `dir`'s.
    pub control: Option<crate::archive::Control>,
    /// The Archive dir tab's directory (`--archive-dir`).
    pub archive_dir: Option<&'a Path>,
    /// Colours and icons.
    pub look: Look,
}

struct RunningSession<'a> {
    dir: PathBuf,
    embedded: Option<&'a Path>,
    interval: Duration,
    open: Option<Open>,
    schemas: Vec<String>,
    history: &'a mut History,
    control: Option<crate::archive::Control>,
    archive_dir: Option<PathBuf>,
    look: Look,
}

/// Run the terminal UI until the user quits (or the process is
/// interrupted). The terminal is restored on every exit.
///
/// # Errors
///
/// A terminal I/O error.
pub fn run(session: Session<'_>, monitor: Monitor) -> io::Result<()> {
    run_refreshing(session, monitor, None).map(|_| ())
}

/// Run the passive screen, optionally accepting completed Kubernetes snapshots.
/// Returns the last directory the screen opened.
///
/// # Errors
///
/// A terminal I/O error.
pub fn run_refreshing(
    session: Session<'_>,
    monitor: Monitor,
    refresh: Option<crate::k8s::Refresh>,
) -> io::Result<PathBuf> {
    let session = RunningSession {
        dir: session.dir.to_owned(),
        embedded: session.embedded,
        interval: session.interval,
        open: session.open,
        schemas: session.schemas,
        history: session.history,
        control: session.control,
        archive_dir: session.archive_dir.map(Path::to_owned),
        look: session.look,
    };
    let mut terminal = hold_screen(ratatui::try_init)?;
    // At once, before anything that can panic: the event loop makes its own
    // (see there) so that it drops before the feeds, and this one covers the
    // mouse capture and the opening of the feeds.
    let _screen = GiveBackScreen;
    // Test seam (feature `test-seams`): standard output's lock is held for
    // ever, as it is by a screen thread stuck writing to a terminal nobody
    // reads, for a test that a signalled run still ends. It says so once the
    // lock is held, so the test does not signal before then.
    #[cfg(feature = "test-seams")]
    if std::env::var_os("ERGO_AERON_TEST_STDOUT_STUCK").is_some() {
        std::thread::spawn(|| {
            let mut held = io::stdout().lock();
            let _ = held.write_all(b"[stdout-lock-held]");
            let _ = held.flush();
            loop {
                std::thread::park();
            }
        });
    }
    let mut writes = InFlight::default();
    let result = capture(monitor.mouse()).and_then(|()| {
        event_loop(
            &mut terminal,
            session,
            monitor,
            &mut writes,
            refresh.as_ref(),
        )
    });
    give_back_screen();
    drop(refresh);
    // A write still waiting when the screen closed: say how it ended.
    if let Some(line) = writes.finish() {
        crate::cli::report(line);
    }
    result
}

/// Whether standard output is still a terminal. Test seam (feature
/// `test-seams`): with `ERGO_AERON_TEST_TERMINAL_GONE_MS` set it is not once
/// the loop that began at `began` is that many milliseconds old, for a test
/// that the loop ends with no signal.
#[cfg_attr(not(feature = "test-seams"), allow(unused_variables))]
fn terminal_up(began: Instant) -> bool {
    #[cfg(feature = "test-seams")]
    {
        // Test seam: a panic on the screen thread, for a test of what the
        // terminal is left in.
        assert!(
            std::env::var_os("ERGO_AERON_TEST_PANIC").is_none(),
            "test panic"
        );
    }
    #[cfg(feature = "test-seams")]
    if std::env::var("ERGO_AERON_TEST_TERMINAL_GONE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .is_some_and(|ms| began.elapsed() >= Duration::from_millis(ms))
    {
        return false;
    }
    io::stdout().is_terminal()
}

/// Whether [`run`] holds the terminal (raw mode, alternate screen): not held,
/// held, or being given back by one thread now.
static SCREEN: AtomicU8 = AtomicU8::new(NOT_HELD);
const NOT_HELD: u8 = 0;
const HELD: u8 = 1;
const GIVING_BACK: u8 = 2;

/// Whether some thread is in the middle of giving the terminal back, so the
/// signal handler's forced exit waits for it instead of cutting it short.
#[must_use]
pub fn giving_back_screen() -> bool {
    SCREEN.load(Ordering::SeqCst) == GIVING_BACK
}

/// Take the terminal with `take`, counting the screen as held from before it
/// starts, so a signal that lands while the terminal is being taken (raw mode
/// is already on) is still given back; a failed take releases it.
fn hold_screen<T>(take: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    SCREEN.store(HELD, Ordering::SeqCst);
    take().inspect_err(|_| {
        // `try_init` has set raw mode and entered the alternate screen by
        // the time its last step (the size query) can fail: undo both.
        ratatui::restore();
        SCREEN.store(NOT_HELD, Ordering::SeqCst);
    })
}

/// How long to sleep next while waiting until `until`: a short nap, never
/// past the end of the wait.
fn nap(now: Instant, until: Instant) -> Duration {
    until
        .saturating_duration_since(now)
        .min(Duration::from_millis(10))
}

/// Let go of the screen without a write: raw mode off, the state released.
/// For the forced exit, when the helper that gives the whole screen back
/// could not start or did not finish in time.
fn abandon_screen() {
    give_back_raw_mode();
    SCREEN.store(NOT_HELD, Ordering::SeqCst);
}

/// Give the terminal back for the forced exit, waiting at most `within`.
///
/// A thread of its own does the writes, which need standard output's lock (a
/// screen thread stuck in a write to a terminal nobody reads holds it for
/// ever); the wait also covers the screen thread giving the screen back
/// itself. Then, whatever happened (no thread could start, or it was
/// starved), raw mode is given back here and the screen released.
pub fn give_back_within(within: Duration) {
    let helper = std::thread::Builder::new()
        .name("give-back".into())
        .spawn(give_back_screen)
        .ok();
    wait_then_abandon(helper.as_ref(), within);
}

/// The wait of [`give_back_within`] for `helper`, then [`abandon_screen`].
fn wait_then_abandon(helper: Option<&std::thread::JoinHandle<()>>, within: Duration) {
    let until = Instant::now() + within;
    while (helper.is_some_and(|t| !t.is_finished()) || giving_back_screen())
        && Instant::now() < until
    {
        std::thread::sleep(nap(Instant::now(), until));
    }
    abandon_screen();
}

/// Leave raw mode if [`run`] holds the terminal, with no write.
///
/// It needs no lock on standard output, which a screen thread stuck writing
/// to a terminal nobody reads holds for ever. The signal handler calls it
/// itself when it cannot start the thread that gives the whole screen back.
pub fn give_back_raw_mode() {
    if SCREEN.load(Ordering::SeqCst) != NOT_HELD {
        let _ = ratatui::crossterm::terminal::disable_raw_mode();
    }
}

/// Give the terminal back if [`run`] holds it, once.
///
/// The signal handler calls this before it ends the process, so a run that
/// is stuck waiting for a reader thread does not leave the terminal raw. A
/// piped command never holds the terminal, so no screen code reaches a pipe.
/// Raw mode goes first: the writes after it wait for standard output's lock.
pub fn give_back_screen() {
    if SCREEN
        .compare_exchange(HELD, GIVING_BACK, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        give_back_raw_mode();
        let _ = execute!(io::stdout(), DisableMouseCapture);
        ratatui::restore();
        SCREEN.store(NOT_HELD, Ordering::SeqCst);
    }
}

/// Gives the terminal back when it drops, so that it can be done before the
/// feeds are waited for.
struct GiveBackScreen;

impl Drop for GiveBackScreen {
    fn drop(&mut self) {
        // A panic: ratatui's hook has restored the terminal and printed the
        // message, and a second restore would move the cursor over it. Its
        // restore leaves the mouse captured, which does not move the cursor.
        if std::thread::panicking() {
            // As in `give_back_screen`: the forced exit waits while the write
            // is under way.
            if SCREEN
                .compare_exchange(HELD, GIVING_BACK, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                let _ = execute!(io::stdout(), DisableMouseCapture);
                SCREEN.store(NOT_HELD, Ordering::SeqCst);
            }
            return;
        }
        give_back_screen();
    }
}

/// Capture the mouse, or give it back to the terminal so it selects text.
fn capture(on: bool) -> io::Result<()> {
    if on {
        execute!(io::stdout(), EnableMouseCapture)
    } else {
        execute!(io::stdout(), DisableMouseCapture)
    }
}

/// The OSC 52 sequence that sets the terminal's clipboard to `text`.
///
/// The terminal decodes it, so it works over ssh and `kubectl exec`; a
/// terminal or multiplexer that does not allow it ignores it.
#[must_use]
pub fn osc52(text: &str) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("\x1b]52;c;");
    for chunk in text.as_bytes().chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(
                    DIGITS[usize::try_from((n >> shift) & 63).unwrap_or(0)],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out.push('\x07');
    out
}

/// Open `what` on the Messages tab, or in production safe mode ask first
/// and open it only on `Enter` ([`answered`]). Every tap goes through here:
/// the start, the Streams tab, the history and any picker to come. The
/// reader of the tap before keeps running until the answer is yes.
fn open(
    s: &mut RunningSession<'_>,
    monitor: &mut Monitor,
    feed: &mut Option<Feed>,
    waiting: &mut Option<Open>,
    what: Open,
) {
    let about = match &what {
        Open::Stream(n, session) => format!(
            "stream {n}{} of the driver in {}",
            session.map_or_else(String::new, |x| format!(" session {x}")),
            s.dir.display()
        ),
        Open::Selected(request) => format!(
            "stream {} session {}{} of the driver in {}",
            request.stream_id,
            request.session_id,
            request
                .channel
                .as_ref()
                .map_or_else(String::new, |ch| format!(" on {ch}")),
            s.dir.display(),
        ),
        Open::Channel { uri, stream, .. } => format!("stream {stream} on channel {uri}"),
    };
    if monitor.warn_before_tap(&clean(&about)) {
        *waiting = Some(what);
        return;
    }
    drop(feed.take());
    *feed = start_tap(s, monitor, &what);
}

/// The taps asked for since the last turn (a watched stream, a history pick),
/// then the answer to a warning that was up. The old reader thread stops when
/// its feed drops.
fn taps(
    s: &mut RunningSession<'_>,
    monitor: &mut Monitor,
    feed: &mut Option<Feed>,
    waiting: &mut Option<Open>,
) {
    if let Some(request) = monitor.take_selected_tap_request() {
        open(s, monitor, feed, waiting, Open::Selected(request));
    }
    if let Some(e) = monitor.take_pick() {
        picked(s, monitor, feed, waiting, e);
    }
    answered(s, monitor, feed, waiting);
}

/// What the tap warning was answered: `Enter` opens what waited, `Esc` drops it.
fn answered(
    s: &mut RunningSession<'_>,
    monitor: &mut Monitor,
    feed: &mut Option<Feed>,
    waiting: &mut Option<Open>,
) {
    match monitor.take_tap_answer() {
        Some(true) => {
            if let Some(what) = waiting.take() {
                drop(feed.take());
                *feed = start_tap(s, monitor, &what);
            }
        }
        Some(false) => *waiting = None,
        None => {}
    }
}

/// Open `what` on the Messages tab and remember it with the schemas loaded.
fn start_tap(s: &mut RunningSession<'_>, monitor: &mut Monitor, what: &Open) -> Option<Feed> {
    if let Some(at) = TABS.iter().position(|t| t.tab == Tab::Messages) {
        monitor.apply(Action::SelectTab(at));
    }
    let (kind, value, stream, feed) = match what {
        Open::Stream(n, session) => (
            Kind::Stream,
            s.dir.display().to_string(),
            *n,
            tap(&s.dir, monitor, *n, *session, None),
        ),
        Open::Selected(request) => (
            Kind::Stream,
            s.dir.display().to_string(),
            request.stream_id,
            tap(
                &s.dir,
                monitor,
                request.stream_id,
                Some(request.session_id),
                request.channel.as_deref(),
            ),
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
fn load(s: &mut RunningSession<'_>, monitor: &mut Monitor, more: &[String]) {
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

/// The archive tabs' readers. They run on threads of their own: a slow archive
/// never stalls the screen.
fn archive_feed(s: &RunningSession<'_>) -> crate::archive::ArchiveFeed {
    // Through the tool's own driver when there is one (spec 8.7).
    let via = s.embedded.unwrap_or(&s.dir);
    crate::archive::ArchiveFeed::start(via, s.control.clone(), s.archive_dir.as_deref(), s.interval)
}

/// When the client was detached, tell the archive's readers and any replay
/// through it to stop; the Archive dir tab's reader, which only reads files,
/// starts again alone.
///
/// None is waited for here: a reader still connecting finishes its connect
/// first (it makes no replay and lists nothing after it), so its thread goes
/// to `closing`, and the top line says CLIENT until `closing` is empty.
fn detach(
    s: &mut RunningSession<'_>,
    monitor: &mut Monitor,
    archive: &mut Option<crate::archive::ArchiveFeed>,
    replay: &mut Option<Feed>,
    closing: &mut Closing,
) {
    if monitor.take_disconnect_request() {
        if let Some(feed) = replay.take() {
            closing.absorb(feed.close());
            monitor.replay_failed("the client was detached".into());
        }
        if let Some(feed) = archive.take() {
            closing.absorb(feed.close());
        }
        s.control = None;
        *archive = s.archive_dir.is_some().then(|| archive_feed(s));
    }
    // Every reader of the client has ended: only now is it PASSIVE again.
    if closing.done() {
        monitor.client_closed();
    }
}

/// Open the control session `control`: a replay from the session before goes
/// with it, as does its reader.
fn reconnect(
    s: &mut RunningSession<'_>,
    control: crate::archive::Control,
    archive: &mut Option<crate::archive::ArchiveFeed>,
    replay: &mut Option<Feed>,
    closing: &mut Closing,
) {
    if let Some(old) = replay.take() {
        closing.absorb(old.close());
    }
    if let Some(old) = archive.take() {
        closing.absorb(old.close());
    }
    *archive = Some(connect(s, control));
}

/// Hand the replay's messages to the Payload tab, and drop the feed when it
/// has stopped.
fn drain_replay(replay: &mut Option<Feed>, monitor: &mut Monitor) {
    if let Some((all, stopped)) = replay.as_ref().map(drain) {
        if !all.is_empty() {
            monitor.take_replay(all, now_ms());
        }
        if let Some(why) = stopped {
            monitor.replay_failed(why);
            *replay = None;
        }
    }
}

/// Start the replay the screen asked for, closing the one before it.
fn restart_replay(
    s: &RunningSession<'_>,
    monitor: &mut Monitor,
    replay: &mut Option<Feed>,
    closing: &mut Closing,
) {
    if let Some(id) = monitor.take_replay_request() {
        if let Some(old) = replay.take() {
            closing.absorb(old.close());
        }
        *replay = open_replay(s, monitor, id);
    }
}

/// Remember `control` and read the archive tabs again through it.
fn connect(
    s: &mut RunningSession<'_>,
    control: crate::archive::Control,
) -> crate::archive::ArchiveFeed {
    s.history.remember(Entry {
        kind: Kind::Control,
        value: control.channel.clone(),
        stream: Some(control.stream_id),
        schemas: Vec::new(),
        at_ms: now_ms(),
    });
    s.history.save();
    s.control = Some(control);
    archive_feed(s)
}

/// Replay recording `id` onto the Payload tab: its tail, then live while it
/// records.
fn open_replay(s: &RunningSession<'_>, monitor: &mut Monitor, id: i64) -> Option<Feed> {
    let control = s.control.clone()?;
    // At most MAX_TAIL is replayed before the feed follows (when the term's
    // start is further back than that, an active recording starts at the end
    // and a stopped one shows MAX_TAIL from the term's start), decoded on the
    // screen thread a bounded few MiB a frame.
    let wanted = Wanted {
        from: ReplayFrom::Tail(REPLAY_TAIL),
        length: None,
        follow: true,
    };
    // Through the tool's own driver when there is one, as the listing goes.
    let feed = Feed::replay(s.embedded.unwrap_or(&s.dir), control, id, wanted);
    monitor.replaying(replay_note(feed.label()));
    Some(feed)
}

/// The status line for a replay of `label`: what it shows, by case.
fn replay_note(label: &str) -> String {
    format!(
        "{label} (from the start of the term that holds the last {tail} MiB; a term that starts \
         over {max} MiB back shows its first {max} MiB when the recording has stopped, and only \
         what comes next while it records; an active recording then goes on live)",
        tail = REPLAY_TAIL >> 20,
        max = MAX_TAIL >> 20
    )
}

/// What `feed` read since the last frame, as one batch (the list is rebuilt
/// once, not per batch), and why it stopped, if it did.
fn drain(feed: &Feed) -> (crate::tap::Batch, Option<String>) {
    let mut all = crate::tap::Batch::default();
    let mut stopped = None;
    for got in feed.drain() {
        match got {
            Ok(b) => {
                all.messages.extend(b.messages);
                all.skipped += b.skipped;
                all.broken += b.broken;
                all.oversize += b.oversize;
                all.dropped += b.dropped;
                all.left.extend(b.left);
            }
            Err(e) => stopped = Some(e.to_string()),
        }
    }
    (all, stopped)
}

/// Act on the history picker's entry: load its schemas, open its stream.
fn picked(
    s: &mut RunningSession<'_>,
    monitor: &mut Monitor,
    feed: &mut Option<Feed>,
    waiting: &mut Option<Open>,
    e: crate::history::Entry,
) {
    match e.kind {
        Kind::Schema => load(s, monitor, &[e.value]),
        Kind::Stream | Kind::Channel => {
            load(s, monitor, &e.schemas);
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
            open(s, monitor, feed, waiting, what);
        }
        Kind::AeronDir | Kind::ArchiveDir | Kind::Control => {}
    }
}

fn poll_snapshot(
    refresh: Option<&crate::k8s::Refresh>,
    s: &mut RunningSession<'_>,
    monitor: &mut Monitor,
    feed: &mut Option<Feed>,
    archive: &mut Option<crate::archive::ArchiveFeed>,
) -> bool {
    let Some(refresh) = refresh else { return false };
    refresh
        .poll(|next| match next {
            Ok(snapshot) => {
                let tapped = monitor.snapshot_stream().cloned();
                s.dir = snapshot.dir;
                s.archive_dir = snapshot.archive;
                monitor.set_snapshot(snapshot.taken_ms);
                monitor.snapshot_note(snapshot.notes.join(" "));
                drop(feed.take());
                if let Some(request) = tapped {
                    *feed = tap(
                        &s.dir,
                        monitor,
                        request.stream_id,
                        Some(request.session_id),
                        request.channel.as_deref(),
                    );
                }
                *archive = s.archive_dir.is_some().then(|| archive_feed(s));
            }
            Err(why) => monitor.snapshot_note(format!("snapshot refresh failed: {why}")),
        })
        .is_some()
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    mut s: RunningSession<'_>,
    mut monitor: Monitor,
    writes: &mut InFlight,
    refresh: Option<&crate::k8s::Refresh>,
) -> io::Result<PathBuf> {
    let mut next_read = Instant::now();
    let mut regions = Regions::default();
    let start = s.open.take();
    let mut feed = None;
    // A tap that waits for its warning to be answered.
    let mut waiting: Option<Open> = None;
    if let Some(what) = start {
        open(&mut s, &mut monitor, &mut feed, &mut waiting, what);
    }
    let mut archive = (s.control.is_some() || s.archive_dir.is_some()).then(|| archive_feed(&s));
    let mut replay: Option<Feed> = None;
    // The readers of a client that was detached or replaced, told to stop and
    // not yet gone; dropping it waits for them a little.
    let mut closing = Closing::default();
    // Declared after the feeds, so it drops before them: a feed waits for its
    // reader thread (a viewer still opening takes up to about 15 s; a replay
    // is waited for 2 s), and a run ended after its five seconds must not
    // leave the terminal raw.
    // Test seam (feature `test-seams`): a panic where `open` or
    // `archive_feed` could panic, with the screen taken and the mouse
    // captured, for a test of what the terminal is left in.
    #[cfg(feature = "test-seams")]
    assert!(
        std::env::var_os("ERGO_AERON_TEST_PANIC_EARLY").is_none(),
        "test early panic"
    );
    let _screen = GiveBackScreen;
    let mut captured = monitor.mouse();
    // A terminal that hangs up makes its input readable for ever (crossterm's
    // poll then spins until its timeout, each turn): end the run when the
    // screen stops being a terminal.
    let began = Instant::now();
    while !monitor.quit() && !crate::embedded::interrupted() && terminal_up(began) {
        if poll_snapshot(refresh, &mut s, &mut monitor, &mut feed, &mut archive) {
            next_read = Instant::now();
        }
        if Instant::now() >= next_read {
            monitor.poll(&s.dir);
            next_read = Instant::now() + s.interval;
        }
        // The key on an archive seen in the counters: the only way a session
        // starts without `--control`. Before the drain, so that no row of the
        // old session is taken after the monitor dropped them.
        if let Some(control) = monitor.take_connect_request() {
            reconnect(&mut s, control, &mut archive, &mut replay, &mut closing);
        }
        detach(
            &mut s,
            &mut monitor,
            &mut archive,
            &mut replay,
            &mut closing,
        );
        if let Some(update) = archive.as_ref().and_then(ArchiveFeed::take_update) {
            monitor.take_archive_with_notes(update);
        }
        restart_replay(&s, &mut monitor, &mut replay, &mut closing);
        drain_replay(&mut replay, &mut monitor);
        taps(&mut s, &mut monitor, &mut feed, &mut waiting);
        if let Some((all, stopped)) = feed.as_ref().map(drain) {
            if !all.is_empty() {
                monitor.take(all, now_ms());
            }
            if let Some(why) = stopped {
                monitor.tap_failed(why);
                feed = None;
            }
        }
        writes.pump(&mut monitor);
        terminal.draw(|f| {
            regions = draw_with(f, &monitor.screen(), &s.look);
        })?;
        monitor.set_page(usize::from(regions.body.1));
        monitor.set_help_max(regions.help_max);
        // Arriving messages are drawn ten times a second, the rest four.
        let tick = if feed.is_some() || replay.is_some() {
            100
        } else {
            250
        };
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
        if monitor.mouse() != captured {
            captured = monitor.mouse();
            capture(captured)?;
        }
        if let Some(text) = monitor.take_copy() {
            let mut out = io::stdout();
            out.write_all(osc52(&text).as_bytes())?;
            out.flush()?;
        }
    }
    Ok(s.dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::{Buffer, CellWidth as _};
    use ratatui::widgets::Widget as _;

    fn spans(lines: &[Line<'_>]) -> usize {
        lines.iter().map(|l| l.spans.len()).sum()
    }

    /// The line says what `range` does with a term that starts further back
    /// than the cap, in both cases, and not that the last 1 MiB is shown.
    #[test]
    fn the_replay_line_says_what_a_big_term_shows_by_case() {
        let line = replay_note("recording 7");
        assert_eq!(
            line,
            "recording 7 (from the start of the term that holds the last 1 MiB; a term that \
             starts over 4 MiB back shows its first 4 MiB when the recording has stopped, and \
             only what comes next while it records; an active recording then goes on live)"
        );
    }

    #[test]
    fn a_long_cell_costs_what_its_column_can_show() {
        let text = "a".repeat(1 << 16);
        let line = cell(&text, None, Style::new(), Some(Look::plain()), 20);
        assert!(line.spans.len() <= 20 + 64, "{}", line.spans.len());
        // A name the edge cuts is still read as a name.
        let named = format!("{}longFieldName: 1", " ".repeat(16));
        let line = cell(&named, None, Style::new(), Some(Look::plain()), 20);
        assert!(line.spans.iter().any(|s| s.content == ":"));
    }

    #[test]
    fn a_long_preview_line_costs_what_the_pane_can_show() {
        let area = Rect::new(0, 0, 80, 10);
        let long = Preview {
            lines: vec!["a".repeat(1 << 16); 20],
            ..Preview::default()
        };
        let clipped = preview_text(&long, area, Look::plain(), false);
        assert!(spans(&clipped) <= 10 * (80 + 64), "{}", spans(&clipped));
        // Wrapped, the first line alone fills the pane.
        let wrapped = preview_text(&long, area, Look::plain(), true);
        assert!(spans(&wrapped) <= 80 * 10 + 64, "{}", spans(&wrapped));
        let short = Preview {
            lines: vec!["b".into(); 20],
            ..Preview::default()
        };
        assert_eq!(preview_text(&short, area, Look::plain(), true).len(), 10);
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn ratatui_never_draws_a_zero_width_char_alone_in_its_span() {
        // What `drawn` relies on, for the list's lines and the preview's.
        let spans = ["e", "\u{301}", "\u{200b}", "f"].map(Span::raw);
        let line = Line::from(spans.to_vec());
        let area = Rect::new(0, 0, 4, 1);
        let mut list = Buffer::empty(area);
        (&line).render(area, &mut list);
        let mut wrapped = Buffer::empty(area);
        Paragraph::new(line)
            .wrap(Wrap { trim: false })
            .render(area, &mut wrapped);
        assert_eq!(list, Buffer::with_lines(["ef  "]));
        assert_eq!(wrapped, list);
    }

    #[test]
    fn columns_is_the_measure_ratatui_draws_by() {
        for c in (0..=u32::from(char::MAX)).filter_map(char::from_u32) {
            let c = printable(c);
            let mut bytes = [0; 4];
            let one: &str = c.encode_utf8(&mut bytes);
            // The pane's measure.
            assert_eq!(columns(c), usize::from(one.cell_width()), "{c:?}");
            // The list's, which drops what it measures as nothing.
            if !matches!(c, '\u{ff9e}' | '\u{ff9f}') {
                assert_eq!(columns(c), Span::raw(one).width(), "{c:?}");
            }
        }
    }

    #[test]
    fn halfwidth_kana_does_not_push_text_out_of_its_cell() {
        // The list draws each pair in one column, so all of this fits in 80.
        let text = format!("{}ABCDEFG", "\u{ff76}\u{ff9e}".repeat(72));
        let area = Rect::new(0, 0, 80, 1);
        let mut buf = Buffer::empty(area);
        (&cell(&text, None, Style::new(), None, 80)).render(area, &mut buf);
        let row: String = (0..80).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(row.contains("ABCDEFG"), "{row}");
    }

    #[test]
    fn text_after_zero_width_chars_stays_on_screen() {
        // Combining marks and zero-width spaces take no column, so what
        // follows them still fits an 80-column cell or pane.
        let cases = [
            format!("{}ABCDEFG", "e\u{301}".repeat(72)),
            format!("a{}ABCDEFG", "\u{200b}".repeat(2_000)),
        ];
        let area = Rect::new(0, 0, 80, 10);
        for case in &cases {
            let at = case.chars().count() - 1;
            let line = cell(case, Some(&vec![at]), Style::new(), None, 80);
            assert!(text(&line).ends_with("ABCDEFG"), "{}", text(&line));
            let marked = line.spans.iter().filter(|s| s.style != Style::new());
            assert_eq!(marked.map(|s| s.content.as_ref()).collect::<String>(), "G");
            let p = Preview {
                lines: vec![case.clone()],
                ..Preview::default()
            };
            for zoomed in [false, true] {
                let drawn = preview_text(&p, area, Look::plain(), zoomed);
                assert!(text(&drawn[0]).ends_with("ABCDEFG"), "zoomed {zoomed}");
            }
        }
        // Wrapped, a line of few columns leaves the pane to the next one.
        for first in [
            format!("a{}", "\u{200b}".repeat(2_000)),
            "e\u{301}".repeat(400),
        ] {
            let p = Preview {
                lines: vec![first, "SECOND_LINE".into()],
                ..Preview::default()
            };
            let drawn = preview_text(&p, area, Look::plain(), true);
            assert_eq!(drawn.get(1).map(|l| text(l)), Some("SECOND_LINE".into()));
        }
    }

    #[test]
    fn only_the_current_match_is_reversed() {
        let p = Preview {
            lines: vec!["stream 1001 session 7".into(), "  price: 12345".into()],
            matches: vec![(1, 2, 7), (1, 9, 14)],
            current: Some(1),
            ..Preview::default()
        };
        let lines = preview_text(&p, Rect::new(0, 0, 80, 10), Look::plain(), false);
        let marked = |line: &Line<'_>, modifier| {
            line.spans
                .iter()
                .filter(|s| s.style.add_modifier.contains(modifier))
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(marked(&lines[0], Modifier::BOLD), "");
        assert_eq!(marked(&lines[1], Modifier::BOLD), "price12345");
        assert_eq!(marked(&lines[1], Modifier::REVERSED), "12345");
    }

    /// In production safe mode every tap asks first, whoever opens it: nothing
    /// is read before `Enter`, `Esc` reads nothing, and the next tap asks again.
    #[test]
    fn production_asks_before_a_tap_opens_and_every_time() {
        use crate::health::Built;
        use crate::keys::Key;
        let safe = crate::safe::detect(
            false,
            |name| (name == "ERGO_AERON_PROD").then(|| "eu-1".into()),
            "box-1",
        );
        let mut monitor = Monitor::new(Built::linked()).with_safe(safe);
        let mut history = History::off();
        let dir = Path::new("/nonexistent-ergo-aeron-tools-test-dir");
        let mut s = RunningSession {
            dir: dir.to_owned(),
            embedded: None,
            interval: Duration::from_millis(50),
            open: None,
            schemas: Vec::new(),
            history: &mut history,
            control: None,
            archive_dir: None,
            look: Look::plain(),
        };
        let mut feed = None;
        let mut waiting = None;
        let on_messages = |m: &Monitor| m.screen().tab == Some(Tab::Messages);
        assert!(!on_messages(&monitor));

        // Asked: the box is up and nothing was opened or even selected.
        open(
            &mut s,
            &mut monitor,
            &mut feed,
            &mut waiting,
            Open::Stream(7, None),
        );
        assert!(monitor.screen().popup.is_some());
        assert_eq!(waiting, Some(Open::Stream(7, None)));
        answered(&mut s, &mut monitor, &mut feed, &mut waiting);
        assert!(!on_messages(&monitor) && waiting.is_some());

        // Esc: nothing read.
        monitor.key(Key::Esc);
        answered(&mut s, &mut monitor, &mut feed, &mut waiting);
        assert!(!on_messages(&monitor) && waiting.is_none() && feed.is_none());

        // The same tap again asks again; Enter opens it.
        open(
            &mut s,
            &mut monitor,
            &mut feed,
            &mut waiting,
            Open::Stream(7, None),
        );
        assert!(monitor.screen().popup.is_some());
        monitor.key(Key::Enter);
        answered(&mut s, &mut monitor, &mut feed, &mut waiting);
        assert!(on_messages(&monitor) && waiting.is_none());

        // And a third asks once more.
        open(
            &mut s,
            &mut monitor,
            &mut feed,
            &mut waiting,
            Open::Stream(8, None),
        );
        assert!(monitor.screen().popup.is_some());
        assert_eq!(waiting, Some(Open::Stream(8, None)));
    }

    /// The tests below change the one process-wide [`SCREEN`] state.
    static SCREEN_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The screen counts as held before the terminal is taken, so a signal
    /// that lands while it is taken still gives it back; a failed take
    /// releases it.
    #[test]
    fn the_screen_is_held_while_the_terminal_is_taken_and_released_if_that_fails() {
        let _one = SCREEN_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SCREEN.store(NOT_HELD, Ordering::SeqCst);
        let got = hold_screen(|| {
            assert_eq!(SCREEN.load(Ordering::SeqCst), HELD, "held during the take");
            Ok(7)
        });
        assert_eq!(got.ok(), Some(7));
        assert_eq!(SCREEN.load(Ordering::SeqCst), HELD);
        SCREEN.store(NOT_HELD, Ordering::SeqCst);
        let failed = hold_screen::<()>(|| Err(io::Error::other("no terminal")));
        assert!(failed.is_err());
        assert_eq!(
            SCREEN.load(Ordering::SeqCst),
            NOT_HELD,
            "not held after a failed take"
        );
    }

    /// The helper that gives the screen back never ran (the thread could not
    /// start) or is starved for the whole wait: the wait still ends on time,
    /// and the screen is let go with the terminal's mode given back.
    #[test]
    fn a_missing_or_starved_helper_does_not_keep_the_screen_held() {
        let _one = SCREEN_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SCREEN.store(HELD, Ordering::SeqCst);
        wait_then_abandon(None, Duration::from_millis(50));
        assert_eq!(SCREEN.load(Ordering::SeqCst), NOT_HELD, "no helper");

        SCREEN.store(GIVING_BACK, Ordering::SeqCst);
        let starved = std::thread::spawn(|| std::thread::sleep(Duration::from_secs(3)));
        let began = Instant::now();
        wait_then_abandon(Some(&starved), Duration::from_millis(60));
        let took = began.elapsed();
        assert_eq!(SCREEN.load(Ordering::SeqCst), NOT_HELD, "starved helper");
        assert!(took >= Duration::from_millis(60), "{took:?}");
        assert!(
            took < Duration::from_millis(500),
            "the wait did not end: {took:?}"
        );
    }

    /// A nap never runs past the end of the wait.
    #[test]
    fn a_nap_is_clamped_to_the_time_left() {
        let now = Instant::now();
        assert_eq!(
            nap(now, now + Duration::from_secs(1)),
            Duration::from_millis(10)
        );
        assert_eq!(
            nap(now, now + Duration::from_millis(3)),
            Duration::from_millis(3)
        );
        assert_eq!(nap(now + Duration::from_millis(5), now), Duration::ZERO);
    }

    /// Detaching (`c`, then Enter) hands the readers over without waiting for
    /// them, and the mark says CLIENT until every one has ended: a reader that
    /// was still connecting makes its client before it sees the stop, so
    /// PASSIVE at once would be false.
    #[cfg(all(feature = "archive", feature = "test-seams"))]
    #[test]
    fn detaching_does_not_wait_and_the_mark_stays_until_the_readers_end() {
        use crate::archive::{Control, hold_readers_for};
        use crate::monitor::ClientState;
        let dir = std::env::temp_dir().join(format!("ergo-detach-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // A channel the reader refuses at once: it makes no client, and so
        // ends as soon as it is told to, but for the held half second.
        let control = Control {
            channel: "refused".into(),
            stream_id: 10,
            response: None,
        };
        let mut history = History::off();
        let mut s = RunningSession {
            dir: dir.clone(),
            embedded: None,
            interval: Duration::from_millis(50),
            open: None,
            schemas: Vec::new(),
            history: &mut history,
            control: Some(control.clone()),
            archive_dir: None,
            look: Look::plain(),
        };
        let mut monitor = Monitor::new(crate::Built::linked())
            .with_archive_tabs(&[Tab::Recordings])
            .with_control(control);
        // Each reader takes half a second to end, as one still connecting does.
        hold_readers_for(500);
        let mut archive = Some(archive_feed(&s));
        let mut replay: Option<Feed> = None;
        let mut closing = Closing::default();
        monitor.key(Key::Char('c'));
        monitor.key(Key::Enter);
        let began = Instant::now();
        detach(
            &mut s,
            &mut monitor,
            &mut archive,
            &mut replay,
            &mut closing,
        );
        let took = began.elapsed();
        assert!(took < Duration::from_millis(250), "waited {took:?}");
        assert!(archive.is_none() && s.control.is_none());
        // Still closing: the mark says so, and the front end does not clear it.
        assert!(!closing.done());
        assert!(matches!(
            monitor.screen().posture,
            Posture::Client {
                state: ClientState::Closing,
                ..
            }
        ));
        let until = Instant::now() + Duration::from_secs(30);
        while !closing.done() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        hold_readers_for(0);
        assert!(closing.done(), "the readers never ended");
        monitor.client_closed();
        assert_eq!(monitor.screen().posture, Posture::Passive);
        let _ = std::fs::remove_dir(&dir);
    }
}
