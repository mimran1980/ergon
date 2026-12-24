//! The key table (spec 8.6): every action has a vim key and a plain key. The
//! terminal maps its own events to [`Key`]; the help overlay and the book
//! read [`KEYS`].

use serde::Serialize;

use crate::monitor::Action;

/// A key press, in the core's own terms (no terminal type).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Key {
    /// A printable character.
    Char(char),
    /// Control plus a letter.
    Ctrl(char),
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Home.
    Home,
    /// End.
    End,
    /// Tab.
    Tab,
    /// Shift-Tab.
    BackTab,
    /// Enter.
    Enter,
    /// Escape.
    Esc,
    /// Backspace.
    Backspace,
    /// A function key.
    F(u8),
    /// Shift plus a function key.
    ShiftF(u8),
}

impl Key {
    /// How the key is written in the help overlay and the book.
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Char(' ') => "Space".into(),
            Self::Char(c) => c.to_string(),
            Self::Ctrl(c) => format!("Ctrl-{c}"),
            Self::Up => "Up".into(),
            Self::Down => "Down".into(),
            Self::Left => "Left".into(),
            Self::Right => "Right".into(),
            Self::PageUp => "PageUp".into(),
            Self::PageDown => "PageDown".into(),
            Self::Home => "Home".into(),
            Self::End => "End".into(),
            Self::Tab => "Tab".into(),
            Self::BackTab => "Shift-Tab".into(),
            Self::Enter => "Enter".into(),
            Self::Esc => "Esc".into(),
            Self::Backspace => "Backspace".into(),
            Self::F(n) => format!("F{n}"),
            Self::ShiftF(n) => format!("Shift-F{n}"),
        }
    }
}

/// One row of the key table: an action, its vim keys and its plain keys.
/// A vim entry of two keys is a sequence (`g g`).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Binding {
    /// The action.
    pub action: Action,
    /// What it does, for the help overlay.
    pub help: &'static str,
    /// Vim keys; each inner slice is one key or a two-key sequence.
    pub vim: &'static [&'static [Key]],
    /// Plain keys.
    pub plain: &'static [Key],
}

use Key::{Char, Ctrl};

/// The key table.
pub const KEYS: &[Binding] = &[
    Binding {
        action: Action::Up,
        help: "move up",
        vim: &[&[Char('k')]],
        plain: &[Key::Up],
    },
    Binding {
        action: Action::Down,
        help: "move down",
        vim: &[&[Char('j')]],
        plain: &[Key::Down],
    },
    Binding {
        action: Action::PageUp,
        help: "half a page up",
        vim: &[&[Ctrl('u')]],
        plain: &[Key::PageUp],
    },
    Binding {
        action: Action::PageDown,
        help: "half a page down",
        vim: &[&[Ctrl('d')]],
        plain: &[Key::PageDown],
    },
    Binding {
        action: Action::Top,
        help: "first row",
        vim: &[&[Char('g'), Char('g')]],
        plain: &[Key::Home],
    },
    Binding {
        action: Action::Bottom,
        help: "last row",
        vim: &[&[Char('G')]],
        plain: &[Key::End],
    },
    Binding {
        action: Action::NextTab,
        help: "next tab",
        vim: &[&[Char('g'), Char('t')]],
        plain: &[Key::Tab],
    },
    Binding {
        action: Action::PrevTab,
        help: "previous tab",
        vim: &[&[Char('g'), Char('T')]],
        plain: &[Key::BackTab],
    },
    Binding {
        action: Action::Open,
        help: "open the selected row's detail (Messages: the message's preview)",
        vim: &[&[Char('l')]],
        plain: &[Key::Enter, Key::Right],
    },
    Binding {
        action: Action::Watch,
        help: "tap selected channel or replay. Messages tab: pick a stream",
        vim: &[&[Char('w')]],
        plain: &[Key::F(4)],
    },
    Binding {
        action: Action::Interpret,
        help: "Messages, Payload: hide or show what the values mean (shown at start)",
        vim: &[&[Char('i')]],
        plain: &[Key::Char('i')],
    },
    Binding {
        action: Action::RawPayload,
        help: "toggle hex and ASCII in the message preview or Streams detail",
        vim: &[&[Char('x')]],
        plain: &[Char('x')],
    },
    Binding {
        action: Action::Related,
        help: "Counters: mark the next link in the detail (owner, stream, ...)",
        vim: &[&[Char('r')]],
        plain: &[Key::F(8)],
    },
    Binding {
        action: Action::Follow,
        help: "Counters: jump to the marked link, on the tab and row it names",
        vim: &[&[Char('f')]],
        plain: &[Key::F(9)],
    },
    Binding {
        action: Action::DetailDown,
        help: "Counters, Streams: scroll the open detail down",
        vim: &[&[Char(']')]],
        plain: &[Key::F(10)],
    },
    Binding {
        action: Action::DetailUp,
        help: "Counters, Streams: scroll the open detail up",
        vim: &[&[Char('[')]],
        plain: &[Key::F(11)],
    },
    Binding {
        action: Action::Back,
        help: "close the detail, the filter or help; quit at the top",
        vim: &[&[Char('q')]],
        plain: &[Key::Esc],
    },
    Binding {
        action: Action::Close,
        help: "close the detail, the filter or help; never quits",
        vim: &[&[Char('h')]],
        plain: &[Key::Left],
    },
    Binding {
        action: Action::Search,
        help: "filter the list; search the preview (regex); capitals: exact case",
        vim: &[&[Char('/')]],
        plain: &[Ctrl('f')],
    },
    Binding {
        action: Action::NextMatch,
        help: "next matching row (in a preview: next match)",
        vim: &[&[Char('n')]],
        plain: &[Key::F(3)],
    },
    Binding {
        action: Action::PrevMatch,
        help: "previous matching row (in a preview: previous match)",
        vim: &[&[Char('N')]],
        plain: &[Key::ShiftF(3)],
    },
    Binding {
        action: Action::Pause,
        help: "pause or resume the live view",
        vim: &[&[Char(' ')]],
        plain: &[Char(' ')],
    },
    Binding {
        action: Action::Mark,
        help: "mark: count counters from now (C2)",
        vim: &[&[Char('m')]],
        plain: &[Key::F(5)],
    },
    Binding {
        action: Action::Sort,
        help: "sort by the next column (again: reverse, then off)",
        vim: &[&[Char('s')]],
        plain: &[Key::F(6)],
    },
    Binding {
        action: Action::History,
        help: "open a stream, channel or schema used before (history)",
        vim: &[&[Char('o')]],
        plain: &[Key::F(7)],
    },
    Binding {
        action: Action::Connect,
        help: "attach or detach an archive client (asks first)",
        vim: &[&[Char('c')]],
        plain: &[Key::F(12)],
    },
    Binding {
        action: Action::Writes,
        help: "--write: this tab's write actions",
        vim: &[&[Char('a')]],
        plain: &[Key::F(2)],
    },
    Binding {
        action: Action::Zoom,
        help: "Messages, Payload: the open preview full screen, wrapped (again: back)",
        vim: &[&[Char('z')]],
        plain: &[Char('z')],
    },
    Binding {
        action: Action::Copy,
        help: "Messages, Payload: copy the open preview to the clipboard (OSC 52)",
        vim: &[&[Char('y')]],
        plain: &[Char('y')],
    },
    Binding {
        action: Action::ArchiveStreams,
        help: "Streams: identified Archive shown, last or hidden if healthy",
        vim: &[&[Char('A')]],
        plain: &[Char('A')],
    },
    Binding {
        action: Action::Mouse,
        help: "mouse capture off, so the terminal selects text (again: on)",
        vim: &[&[Char('M')]],
        plain: &[Char('M')],
    },
    Binding {
        action: Action::Help,
        help: "help",
        vim: &[&[Char('?')]],
        plain: &[Key::F(1)],
    },
];

/// One key the screen shows that it takes now (the hint line).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Hint {
    /// The key to press, from [`KEYS`].
    pub key: Key,
    /// What it does here, in a word or two.
    pub does: &'static str,
}

/// The key of [`KEYS`] a hint shows for `action`: its single vim key, or
/// with `plain` (or none such) its first plain key.
pub(crate) fn key_of(action: Action, plain: bool) -> Option<Key> {
    let b = KEYS.iter().find(|b| b.action == action)?;
    let vim = b.vim.iter().find(|seq| seq.len() == 1 && !plain);
    vim.and_then(|seq| seq.first())
        .or_else(|| b.plain.first())
        .copied()
}

/// Turns keys into actions, holding the first key of a vim sequence.
#[derive(Clone, Debug, Default)]
pub struct KeyMap {
    pending: Option<Key>,
}

impl KeyMap {
    /// Feed one key; returns the action it completes, if any. A key that
    /// starts a sequence returns `None` and is held; a held key followed by
    /// a key that completes nothing is dropped, and the new key is read alone.
    pub fn feed(&mut self, key: Key) -> Option<Action> {
        if let Some(first) = self.pending.take()
            && let Some(b) = KEYS
                .iter()
                .find(|b| b.vim.iter().any(|seq| *seq == [first, key]))
        {
            return Some(b.action);
        }
        if let Some(b) = KEYS
            .iter()
            .find(|b| b.plain.contains(&key) || b.vim.iter().any(|seq| *seq == [key]))
        {
            return Some(b.action);
        }
        if KEYS
            .iter()
            .any(|b| b.vim.iter().any(|seq| seq.len() == 2 && seq[0] == key))
        {
            self.pending = Some(key);
        }
        None
    }
}
