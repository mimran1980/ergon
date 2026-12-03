//! Drawing of the writer flow ([`crate::writer`]), kept apart from the tabs:
//! the menu, the preview pane with its confirm box, and the result line. No
//! behaviour here.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::style::{Look, Role};
use crate::tables::clean;
use crate::writer::View;

/// Draw `view` over `area`, the screen below the tab bar and filter line.
pub fn draw(frame: &mut Frame<'_>, area: Rect, view: &View, look: Look) {
    match view {
        View::Menu { items, selected } => {
            let lines: Vec<Line<'_>> = items
                .iter()
                .enumerate()
                .map(|(i, text)| {
                    let line = Line::from(clean(text));
                    if i == *selected {
                        line.style(Style::new().add_modifier(Modifier::REVERSED))
                    } else {
                        line
                    }
                })
                .collect();
            pane(
                frame,
                area,
                " write actions: Enter previews, Esc closes ",
                lines,
            );
        }
        View::Confirm {
            lines,
            form,
            token,
            typed,
            wrong,
        } => {
            // The box keeps its three rows at the foot however small the
            // screen; the preview takes what is left.
            let [preview, confirm] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(4)]).areas(area);
            pane(
                frame,
                preview,
                " preview: nothing is sent yet ",
                lines.iter().map(|l| Line::from(clean(l))).collect(),
            );
            let note = if *wrong {
                Line::styled("does not match; nothing was sent", look.style(Role::Error))
            } else {
                Line::from(format!("type the {form}; Enter sends, Esc cancels"))
            };
            pane(
                frame,
                confirm,
                &format!(" to confirm: {token} "),
                vec![Line::from(format!("> {}_", clean(typed))), note],
            );
        }
        View::Result { text } => {
            // The log's path ends the line, so the pane takes what it wraps
            // to, plus its title and two rows for where word wrap breaks.
            let wrapped = text
                .chars()
                .count()
                .div_ceil(usize::from(area.width.max(1)));
            let height = u16::try_from(wrapped + 3)
                .unwrap_or(u16::MAX)
                .min(area.height);
            let foot = Rect::new(area.x, area.bottom() - height, area.width, height);
            pane(
                frame,
                foot,
                " last write (Esc clears) ",
                vec![Line::from(clean(text))],
            );
        }
    }
}

fn pane(frame: &mut Frame<'_>, area: Rect, title: &str, lines: Vec<Line<'_>>) {
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::new().borders(Borders::TOP).title(clean(title))),
        area,
    );
}
