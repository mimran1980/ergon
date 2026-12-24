//! Colour and icons, defined once for the terminal UI and the command line.
//!
//! A [`Role`] is a meaning (healthy, warning, error, an id, secondary text, a
//! header, the selected row); each maps to one of the 16 base ANSI colours or
//! to a modifier, so it reads on a dark or a light background, and the same
//! role is the same colour on every tab and command. Secondary text is dimmed
//! in the terminal's own foreground colour, not painted a colour of its own,
//! so it reads on any theme. An [`Icon`] is a semantic (stream,
//! recording, lag, ...); an [`IconSet`] draws it in one of four tiers: Nerd
//! Font glyphs, emoji, plain Unicode symbols and ASCII tags.
//!
//! What a row of a tab means (healthy, lagging, dead) is decided here
//! ([`row_look`]) from the cells of the table, so both front ends agree.
//!
//! A program cannot read which font a terminal uses. [`choose_icons`] picks
//! the Nerd tier only when a Nerd Font is installed ([`nerd_font_installed`])
//! or `NERD_FONT=1`, which says the font is installed, not that the terminal
//! selected it: a terminal on another font sets `--icons emoji`.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use clap::ValueEnum;
#[cfg(feature = "tui")]
use ratatui::style::{Color, Modifier, Style};

use crate::health::{Health, Verdict, WATCHED_ARCHIVE_TYPES, WATCHED_SYSTEM};
pub use crate::streams::LAG_HEADROOM_PCT;
use crate::streams::{IPC_PREFIX, StreamWarning, stream_warning};
use crate::tables::{Tab, Table};

/// The end of a coloured run.
pub const RESET: &str = "\x1b[0m";

/// What a piece of text means. One role is one colour, everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// No style.
    Plain,
    /// Healthy, running: green.
    Ok,
    /// Warning, lagging, stale: yellow.
    Warn,
    /// Error, dead, invalid: red.
    Error,
    /// An id or a name: cyan.
    Id,
    /// Secondary text: dimmed, in the default foreground colour.
    Dim,
    /// A header: bold.
    Header,
    /// The selected row: reversed (the only fill).
    Selected,
}

impl Role {
    /// Every role.
    pub const ALL: [Self; 8] = [
        Self::Plain,
        Self::Ok,
        Self::Warn,
        Self::Error,
        Self::Id,
        Self::Dim,
        Self::Header,
        Self::Selected,
    ];

    /// The ANSI SGR parameter of the role, empty for [`Role::Plain`].
    ///
    /// A colour is one parameter (`32` for green); the dim role is the
    /// modifier `2`, and the header and the selected row are `1` and `7`.
    #[must_use]
    pub const fn sgr(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Ok => "32",
            Self::Warn => "33",
            Self::Error => "31",
            Self::Id => "36",
            Self::Dim => "2",
            Self::Header => "1",
            Self::Selected => "7",
        }
    }

    /// The role as a ratatui style: a base colour for most roles, a modifier
    /// for the dim, header and selected roles.
    #[cfg(feature = "tui")]
    #[must_use]
    pub const fn tui(self) -> Style {
        match self {
            Self::Plain => Style::new(),
            Self::Ok => Style::new().fg(Color::Green),
            Self::Warn => Style::new().fg(Color::Yellow),
            Self::Error => Style::new().fg(Color::Red),
            Self::Id => Style::new().fg(Color::Cyan),
            Self::Dim => Style::new().add_modifier(Modifier::DIM),
            Self::Header => Style::new().add_modifier(Modifier::BOLD),
            Self::Selected => Style::new().add_modifier(Modifier::REVERSED),
        }
    }
}

/// What an icon stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Healthy.
    Ok,
    /// A warning.
    Warning,
    /// An error.
    Error,
    /// Lagging behind.
    Lag,
    /// Stopped, dead or blocked.
    Stopped,
    /// Paused.
    Paused,
    /// Live, running now.
    Live,
    /// Connected.
    Connected,
    /// A stream.
    Stream,
    /// A publication.
    Publication,
    /// A subscription.
    Subscription,
    /// A recording.
    Recording,
    /// An archive.
    Archive,
    /// The driver.
    Driver,
    /// A counter.
    Counter,
}

impl Icon {
    /// Every icon.
    pub const ALL: [Self; 15] = [
        Self::Ok,
        Self::Warning,
        Self::Error,
        Self::Lag,
        Self::Stopped,
        Self::Paused,
        Self::Live,
        Self::Connected,
        Self::Stream,
        Self::Publication,
        Self::Subscription,
        Self::Recording,
        Self::Archive,
        Self::Driver,
        Self::Counter,
    ];
}

/// How icons are drawn: three glyph tiers and a text fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSet {
    /// Nerd Font glyphs (Font Awesome range): one cell wide.
    Nerd,
    /// Emoji with default emoji presentation: two cells wide.
    Emoji,
    /// Plain Unicode symbols: one cell wide.
    Unicode,
    /// ASCII tags (`OK`, `WARN`, `ERR`): four cells wide, space padded.
    Ascii,
}

impl IconSet {
    /// Every tier.
    pub const ALL: [Self; 4] = [Self::Nerd, Self::Emoji, Self::Unicode, Self::Ascii];

    /// The cells of the icon column in this tier.
    #[must_use]
    pub const fn width(self) -> usize {
        match self {
            Self::Nerd | Self::Unicode => 1,
            Self::Emoji => 2,
            Self::Ascii => 4,
        }
    }

    /// The glyph or tag of `icon`, not padded.
    #[must_use]
    pub const fn glyph(self, icon: Icon) -> &'static str {
        match self {
            Self::Nerd => match icon {
                Icon::Ok => "\u{f00c}",
                Icon::Warning => "\u{f071}",
                Icon::Error => "\u{f057}",
                Icon::Lag => "\u{f017}",
                Icon::Stopped => "\u{f04d}",
                Icon::Paused => "\u{f04c}",
                Icon::Live => "\u{f111}",
                Icon::Connected => "\u{f1e6}",
                Icon::Stream => "\u{f0ec}",
                Icon::Publication => "\u{f093}",
                Icon::Subscription => "\u{f019}",
                Icon::Recording => "\u{f130}",
                Icon::Archive => "\u{f187}",
                Icon::Driver => "\u{f013}",
                Icon::Counter => "\u{f292}",
            },
            Self::Emoji => match icon {
                Icon::Ok => "\u{2705}",
                Icon::Warning => "\u{1f7e1}",
                Icon::Error => "\u{274c}",
                Icon::Lag => "\u{1f40c}",
                Icon::Stopped => "\u{26d4}",
                Icon::Paused => "\u{1f4a4}",
                Icon::Live => "\u{1f534}",
                Icon::Connected => "\u{1f7e2}",
                Icon::Stream => "\u{1f30a}",
                Icon::Publication => "\u{1f4e4}",
                Icon::Subscription => "\u{1f4e5}",
                Icon::Recording => "\u{1f4fc}",
                Icon::Archive => "\u{1f4e6}",
                Icon::Driver => "\u{1f527}",
                Icon::Counter => "\u{1f522}",
            },
            Self::Unicode => match icon {
                Icon::Ok => "\u{2713}",
                Icon::Warning => "\u{25b2}",
                Icon::Error => "\u{2717}",
                Icon::Lag => "\u{2193}",
                Icon::Stopped => "\u{25a0}",
                Icon::Paused => "\u{2016}",
                Icon::Live => "\u{25cf}",
                Icon::Connected => "\u{25c6}",
                Icon::Stream => "\u{2248}",
                Icon::Publication => "\u{25b8}",
                Icon::Subscription => "\u{25c2}",
                Icon::Recording => "\u{25c9}",
                Icon::Archive => "\u{25a4}",
                Icon::Driver => "\u{2302}",
                Icon::Counter => "#",
            },
            Self::Ascii => match icon {
                Icon::Ok => "OK",
                Icon::Warning => "WARN",
                Icon::Error => "ERR",
                Icon::Lag => "LAG",
                Icon::Stopped => "STOP",
                Icon::Paused => "HOLD",
                Icon::Live => "LIVE",
                Icon::Connected => "CONN",
                Icon::Stream => "STRM",
                Icon::Publication => "PUB",
                Icon::Subscription => "SUB",
                Icon::Recording => "REC",
                Icon::Archive => "ARCH",
                Icon::Driver => "DRV",
                Icon::Counter => "CTR",
            },
        }
    }

    /// The icon padded with spaces to [`Self::width`] cells, for a column of
    /// its own (an icon never sits inside an aligned number column).
    #[must_use]
    pub fn cell(self, icon: Icon) -> String {
        self.painted(&Look::plain(), icon, Role::Plain)
    }

    /// [`Self::cell`] with the glyph in `role`'s colour (the padding stays
    /// outside the colour).
    #[must_use]
    pub fn painted(self, look: &Look, icon: Icon, role: Role) -> String {
        let glyph = self.glyph(icon);
        // An emoji is two cells whatever its char count.
        let used = if self == Self::Emoji {
            2
        } else {
            glyph.chars().count()
        };
        format!(
            "{}{}",
            look.paint(role, glyph),
            " ".repeat(self.width().saturating_sub(used))
        )
    }
}

/// `--color`: when the command line is coloured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum ColorWhen {
    /// On a terminal, unless `NO_COLOR` is set; `CLICOLOR_FORCE` forces it on.
    #[default]
    Auto,
    /// Always, even in a pipe.
    Always,
    /// Never, and no icons: plain text.
    Never,
}

/// `--icons`: which icon tier to draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum IconChoice {
    /// From `ERGO_AERON_ICONS`, else the locale, the font list and the terminal.
    #[default]
    Auto,
    /// Nerd Font glyphs.
    Nerd,
    /// Emoji.
    Emoji,
    /// Plain Unicode symbols.
    Unicode,
    /// ASCII tags: `OK`, `WARN`, `ERR`.
    Ascii,
}

impl IconChoice {
    /// The tier asked for, `None` for `auto`.
    #[must_use]
    pub const fn set(self) -> Option<IconSet> {
        match self {
            Self::Auto => None,
            Self::Nerd => Some(IconSet::Nerd),
            Self::Emoji => Some(IconSet::Emoji),
            Self::Unicode => Some(IconSet::Unicode),
            Self::Ascii => Some(IconSet::Ascii),
        }
    }
}

/// How output is dressed: colours on or off, and which icons (none for plain).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// Colours (SGR on the command line, styles in the terminal UI).
    pub color: bool,
    /// The icon tier, or `None` for no icon column.
    pub icons: Option<IconSet>,
}

impl Look {
    /// No colour and no icons: the plain text of the tables and the book.
    #[must_use]
    pub const fn plain() -> Self {
        Self {
            color: false,
            icons: None,
        }
    }

    /// What the flags alone say, with nothing read from the environment:
    /// `--color always` dresses the output (ASCII icons unless `--icons`
    /// names a tier), anything else is plain. The binary replaces it with
    /// [`resolve`].
    #[must_use]
    pub const fn forced(color: ColorWhen, icons: IconChoice) -> Self {
        match color {
            ColorWhen::Always => Self {
                color: true,
                icons: Some(match icons.set() {
                    Some(set) => set,
                    None => IconSet::Ascii,
                }),
            },
            ColorWhen::Auto | ColorWhen::Never => Self::plain(),
        }
    }

    /// `text` in `role` as an ANSI run; unchanged when colour is off, the
    /// role is plain or the text is empty.
    #[must_use]
    pub fn paint(&self, role: Role, text: &str) -> String {
        if self.color && !role.sgr().is_empty() && !text.is_empty() {
            format!("\x1b[{}m{text}{RESET}", role.sgr())
        } else {
            text.to_owned()
        }
    }

    /// The icon column's width on `tab`, 0 when it has none.
    #[must_use]
    pub const fn gutter(&self, tab: Option<Tab>) -> usize {
        match (self.icons, tab) {
            (Some(set), Some(tab)) if has_status(tab) => set.width(),
            _ => 0,
        }
    }

    /// The style of `role` in the terminal UI. Without colour only the
    /// modifiers stay (bold, dim, reversed), never a colour.
    #[cfg(feature = "tui")]
    #[must_use]
    pub const fn style(&self, role: Role) -> Style {
        if self.color {
            return role.tui();
        }
        match role {
            Role::Header | Role::Error => Style::new().add_modifier(Modifier::BOLD),
            Role::Dim => Style::new().add_modifier(Modifier::DIM),
            Role::Selected => role.tui(),
            Role::Plain | Role::Ok | Role::Warn | Role::Id => Style::new(),
        }
    }
}

/// Whether the command line is coloured: `--color` first, then `NO_COLOR` (any
/// non-empty value), `CLICOLOR_FORCE` (non-empty and not `0`), `CLICOLOR=0`
/// and `TERM=dumb`, then whether stdout is a terminal.
#[must_use]
pub fn color_enabled(when: ColorWhen, tty: bool, var: &impl Fn(&str) -> Option<String>) -> bool {
    let set = |k: &str| var(k).is_some_and(|v| !v.is_empty());
    match when {
        ColorWhen::Never => false,
        ColorWhen::Always => true,
        ColorWhen::Auto => {
            if set("NO_COLOR") {
                false
            } else if clicolor_force(var) {
                true
            } else {
                tty && var("CLICOLOR").as_deref() != Some("0")
                    && var("TERM").as_deref() != Some("dumb")
            }
        }
    }
}

/// `CLICOLOR_FORCE` is set to something other than empty or `0`.
fn clicolor_force(var: &impl Fn(&str) -> Option<String>) -> bool {
    var("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0")
}

/// Whether the locale names UTF-8: the first non-empty of `LC_ALL`,
/// `LC_CTYPE` and `LANG` says so.
#[must_use]
pub fn utf8_locale(var: &impl Fn(&str) -> Option<String>) -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|k| var(k).filter(|v| !v.is_empty()))
        .is_some_and(|v| {
            let v = v.to_ascii_lowercase();
            v.contains("utf-8") || v.contains("utf8")
        })
}

/// Terminals (`TERM_PROGRAM`) known to draw emoji.
const EMOJI_TERMINALS: [&str; 6] = [
    "iTerm.app",
    "Apple_Terminal",
    "WezTerm",
    "vscode",
    "ghostty",
    "kitty",
];

/// The icon tier to draw: the flag, then `ERGO_AERON_ICONS`, then detection.
///
/// Detection needs a UTF-8 locale and `TERM` other than `dumb` for anything
/// above ASCII. Then the Nerd tier when `NERD_FONT=1` or `nerd_font()` says a
/// Nerd Font is installed (asked only then); emoji on a terminal known to draw
/// it; otherwise plain Unicode symbols. A value of `ERGO_AERON_ICONS` that is
/// not a tier (or is `auto`) is ignored.
#[must_use]
pub fn choose_icons(
    flag: IconChoice,
    var: &impl Fn(&str) -> Option<String>,
    nerd_font: impl FnOnce() -> bool,
) -> IconSet {
    if let Some(set) = flag.set() {
        return set;
    }
    if let Some(set) = var("ERGO_AERON_ICONS")
        .and_then(|v| IconChoice::from_str(v.trim(), true).ok())
        .and_then(IconChoice::set)
    {
        return set;
    }
    if !utf8_locale(var) || var("TERM").as_deref() == Some("dumb") {
        return IconSet::Ascii;
    }
    if var("NERD_FONT").as_deref() == Some("1") || nerd_font() {
        return IconSet::Nerd;
    }
    let known = var("TERM_PROGRAM").is_some_and(|p| EMOJI_TERMINALS.contains(&p.as_str()))
        || var("TERM").as_deref() == Some("xterm-kitty");
    if known {
        IconSet::Emoji
    } else {
        IconSet::Unicode
    }
}

/// How long the probe keeps a Nerd Font answer.
const PROBE_TTL_SECS: u64 = 24 * 60 * 60;
/// How long `fc-list` may take.
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// Directory entries read per font directory, at most.
const PROBE_ENTRIES: usize = 20_000;

/// Whether a font listing or file name names a Nerd Font: `Nerd Font` or
/// `NerdFont` in any case, or a family ending `NFM` or `NFP` (the names of
/// the Windows-compatible variants).
#[must_use]
pub fn names_nerd_font(listing: &str) -> bool {
    let lower = listing.to_ascii_lowercase();
    lower.contains("nerd font")
        || lower.contains("nerdfont")
        || listing
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|t| t == "NFM" || t == "NFP")
}

/// The cache line for an answer given at `now_s` (seconds since the epoch).
#[must_use]
pub fn cache_line(now_s: u64, found: bool) -> String {
    format!("{now_s} {}\n", u8::from(found))
}

/// The answer in a cache file's text, when it is under 24 hours old at `now_s`.
#[must_use]
pub fn cached(text: &str, now_s: u64) -> Option<bool> {
    let (when, found) = text.trim().split_once(' ')?;
    let when: u64 = when.parse().ok()?;
    let fresh = now_s >= when && now_s - when < PROBE_TTL_SECS;
    match found {
        "1" if fresh => Some(true),
        "0" if fresh => Some(false),
        _ => None,
    }
}

/// Whether a font directory holds a Nerd Font file: its own file names and
/// those of its sub-directories, one level down and no further. Read-only.
#[must_use]
pub fn dir_has_nerd_font(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten().take(PROBE_ENTRIES) {
        if names_nerd_font(&entry.file_name().to_string_lossy()) {
            return true;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && let Ok(inner) = std::fs::read_dir(entry.path())
            && inner
                .flatten()
                .take(PROBE_ENTRIES)
                .any(|e| names_nerd_font(&e.file_name().to_string_lossy()))
        {
            return true;
        }
    }
    false
}

/// macOS: the font directories' file names.
fn macos_has_nerd_font(home: Option<&OsStr>) -> bool {
    let mut dirs = vec![
        PathBuf::from("/Library/Fonts"),
        PathBuf::from("/System/Library/Fonts"),
    ];
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        dirs.insert(0, Path::new(home).join("Library").join("Fonts"));
    }
    dirs.iter().any(|d| dir_has_nerd_font(d))
}

/// Elsewhere: `fc-list`, given [`PROBE_TIMEOUT`], then killed.
fn fc_list_has_nerd_font() -> bool {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("fc-list")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let Some(out) = child.stdout.take() else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let found = probe_text(out).is_some_and(|text| names_nerd_font(&text));
        let _ = tx.send(found);
    });
    let listing = rx.recv_timeout(PROBE_TIMEOUT);
    let _ = child.kill();
    let _ = child.wait();
    listing.unwrap_or(false)
}

fn probe_text(reader: impl Read) -> Option<String> {
    let limit = crate::budget::ICON_PROBE;
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit)
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
}

/// Whether a Nerd Font is installed, read from `cache` when it holds an answer
/// under 24 hours old at `now_s`, else probed (macOS: font file names;
/// elsewhere: `fc-list`) and written back to `cache`.
///
/// Installed is not selected: the terminal may use another font.
#[must_use]
pub fn nerd_font_installed(cache: Option<&Path>, now_s: u64) -> bool {
    if let Some(hit) = cache
        .and_then(|p| crate::tap::open_regular(p).ok())
        .and_then(probe_text)
        .and_then(|t| cached(&t, now_s))
    {
        return hit;
    }
    let found = if cfg!(target_os = "macos") {
        macos_has_nerd_font(std::env::var_os("HOME").as_deref())
    } else {
        fc_list_has_nerd_font()
    };
    if let Some(path) = cache {
        let _ = cache_probe(path, cache_line(now_s, found).as_bytes());
    }
    found
}

#[cfg(unix)]
fn cache_probe(path: &Path, text: &[u8]) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags, fstat, open, openat, renameat, unlinkat};
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(());
    };
    crate::history::create_dir(parent)?;
    let dir = open(
        parent,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let stat = fstat(&dir)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Ok(());
    }
    let tmp = format!(
        ".icons-probe-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let fd = openat(
        &dir,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    std::fs::File::from(fd)
        .write_all(text)
        .and_then(|()| Ok(renameat(&dir, tmp.as_str(), &dir, name)?))
        .inspect_err(|_| {
            let _ = unlinkat(&dir, tmp.as_str(), AtFlags::empty());
        })
}

#[cfg(not(unix))]
const fn cache_probe(_path: &Path, _text: &[u8]) -> std::io::Result<()> {
    Ok(())
}

/// The probe's cache file, beside the history file.
fn probe_cache(no_history: bool) -> Option<PathBuf> {
    if no_history {
        return None;
    }
    crate::history::default_path().map(|p| p.with_file_name("icons-probe"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn f01_cache_refresh_preserves_the_previous_file_for_open_readers()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("ergo-icon-cache-{}", std::process::id()));
        crate::history::create_dir(&dir)?;
        let path = dir.join("icons-probe");
        fs::write(&path, "stale cache")?;
        let mut previous = fs::File::open(&path)?;
        let _ = nerd_font_installed(Some(&path), 100_000);
        let refreshed = fs::read_to_string(&path)?;
        let mut original = String::new();
        previous.read_to_string(&mut original)?;
        fs::remove_dir_all(dir)?;
        assert!(cached(&refreshed, 100_000).is_some());
        assert_eq!(original, "stale cache");
        Ok(())
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// The command line's look for this process.
///
/// Colour per [`color_enabled`], and icons only when the output is dressed
/// (stdout is a terminal, or colour is forced by `--color always` or
/// `CLICOLOR_FORCE`) and `--color never` was not given. Anything else is
/// [`Look::plain`], byte-identical to the book.
#[must_use]
pub fn resolve(color: ColorWhen, icons: IconChoice, tty: bool, no_history: bool) -> Look {
    let colored = color_enabled(color, tty, &env);
    // A pipe is dressed only when colour is on (forced, and not `NO_COLOR`).
    if color == ColorWhen::Never || !(tty || colored) {
        return Look::plain();
    }
    Look {
        color: colored,
        icons: Some(choose_icons(icons, &env, || {
            nerd_font_installed(probe_cache(no_history).as_deref(), now_secs())
        })),
    }
}

/// The terminal UI's look: colour per [`color_enabled`] on a terminal, icons
/// always.
#[must_use]
pub fn resolve_tui(color: ColorWhen, icons: IconChoice, no_history: bool) -> Look {
    Look {
        color: color_enabled(color, true, &env),
        icons: Some(choose_icons(icons, &env, || {
            nerd_font_installed(probe_cache(no_history).as_deref(), now_secs())
        })),
    }
}

/// Whether `tab`'s rows carry a status icon (decoded messages do not).
#[must_use]
pub const fn has_status(tab: Tab) -> bool {
    !tab.is_messages()
}

/// The role of each char of a decoded message, as the Messages tab colours it.
///
/// Used for its list line and preview lines: a field name is an id, a string or an
/// enum is [`Role::Ok`], what a value means (`-> 2025-12-01 ... (ns,
/// schema)`) is a header, `null` and `absent` are dim, and numbers and the
/// rest are plain.
#[must_use]
pub fn decoded_roles(text: &str) -> Vec<Role> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut roles = vec![Role::Plain; n];
    let at = |i: usize| chars.get(i).copied();
    // The last char that was not a space: a bare word after `:` or `|` is a
    // value.
    let mut after = ' ';
    let mut i = 0;
    while i < n {
        let c = chars[i];
        let start = i;
        if c == '"' {
            i += 1;
            while i < n && chars[i] != '"' {
                i += if chars[i] == '\\' { 2 } else { 1 };
            }
            i = (i + 1).min(n);
            roles[start..i].fill(Role::Ok);
        } else if c == '-' && at(i + 1) == Some('>') {
            // The meaning runs to the end of its `(unit, how)`.
            i = chars[i..]
                .iter()
                .position(|&c| c == ')')
                .map_or(n, |p| i + p + 1);
            roles[start..i].fill(Role::Header);
        } else if c.is_alphabetic() || c == '_' {
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let role = if at(i) == Some(':') {
                Role::Id
            } else if !matches!(after, ':' | '|') {
                Role::Plain
            } else if matches!(word.as_str(), "null" | "absent") {
                Role::Dim
            } else {
                Role::Ok
            };
            roles[start..i].fill(role);
        } else {
            i += 1;
        }
        if let Some(&last) = chars[start..i].iter().rev().find(|c| !c.is_whitespace()) {
            after = last;
        }
    }
    roles
}

/// What a row looks like: its icon and role, and whether the whole row takes
/// the role (a warning or an error) or only the icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLook {
    /// The icon.
    pub icon: Icon,
    /// The role of the icon, and of the row when `whole_row`.
    pub role: Role,
    /// Colour every cell with the role, not only the icon.
    pub whole_row: bool,
}

/// An active recording more than this many bytes behind its stream is lagging.
pub const LAG_RECORDING_BYTES: i64 = 1 << 20;

fn cell<'a>(columns: &[&str], row: &'a [String], name: &str) -> Option<&'a str> {
    columns
        .iter()
        .position(|c| *c == name)
        .and_then(|i| row.get(i))
        .map(String::as_str)
}

const fn looks(icon: Icon, role: Role, whole_row: bool) -> RowLook {
    RowLook {
        icon,
        role,
        whole_row,
    }
}

/// The look of one row of `tab`, from its cells; `None` when the tab's rows
/// carry no status.
///
/// - Counters: a watched counter that rose is an error, one above zero a
///   warning; the rest are dim.
/// - Streams: a publisher at its limit, or an IPC publication with no
///   subscriber, is dead (error); a publisher with under
///   [`LAG_HEADROOM_PCT`] of its window left is lagging (warning); the rest
///   are healthy.
/// - Errors are errors, loss rows warnings, the driver's rows dim.
/// - Recordings and archive entries: INVALID is an error, an unknown state a
///   warning, DELETED dim, an active recording lagging past
///   [`LAG_RECORDING_BYTES`] a warning, else healthy.
#[must_use]
pub fn row_look(tab: Tab, columns: &[&str], row: &[String]) -> Option<RowLook> {
    let get = |name: &str| cell(columns, row, name);
    Some(match tab {
        Tab::Messages | Tab::Payload => return None,
        Tab::Counters => {
            let id: i32 = get("id")?.parse().ok()?;
            let type_id: i32 = get("type")?.parse().ok()?;
            let value: i64 = get("value")?.parse().ok()?;
            let watched = (type_id == 0 && WATCHED_SYSTEM.contains(&id))
                || WATCHED_ARCHIVE_TYPES.contains(&type_id);
            let rising = get("per s")
                .and_then(|s| s.parse::<f64>().ok())
                .is_some_and(|r| r > 0.0);
            match (watched && value > 0, rising) {
                (true, true) => looks(Icon::Error, Role::Error, true),
                (true, false) => looks(Icon::Warning, Role::Warn, true),
                (false, _) => looks(Icon::Counter, Role::Dim, false),
            }
        }
        Tab::Streams => {
            let headroom = get("headroom %").and_then(|s| s.parse::<f64>().ok());
            let publishes = get("pub pos").is_some_and(|s| s != "-");
            let ipc = get("channel").is_some_and(|c| c.starts_with(IPC_PREFIX));
            let alone = get("subscribers (id@pos)").is_none_or(str::is_empty);
            match stream_warning(headroom, publishes, ipc, alone) {
                Some(StreamWarning::Stopped) => looks(Icon::Stopped, Role::Error, true),
                Some(StreamWarning::Lagging) => looks(Icon::Lag, Role::Warn, true),
                None if publishes => looks(Icon::Publication, Role::Ok, false),
                None => looks(Icon::Subscription, Role::Ok, false),
            }
        }
        Tab::Errors => looks(Icon::Error, Role::Error, true),
        Tab::Loss => looks(Icon::Warning, Role::Warn, false),
        Tab::Driver => looks(Icon::Driver, Role::Dim, false),
        Tab::Recordings | Tab::ArchiveDir => match get("state") {
            Some("INVALID") => looks(Icon::Error, Role::Error, true),
            Some(s) if s.starts_with("UNKNOWN") => looks(Icon::Warning, Role::Warn, true),
            Some("DELETED") => looks(Icon::Stopped, Role::Dim, false),
            // The counters-only view has only active recordings.
            _ if get("stop pos") == Some("-") || get("source pos").is_some() => {
                let lag = get("lag").and_then(|s| s.parse::<i64>().ok());
                if lag.is_some_and(|l| l > LAG_RECORDING_BYTES) {
                    looks(Icon::Lag, Role::Warn, true)
                } else {
                    looks(Icon::Live, Role::Ok, false)
                }
            }
            _ if tab == Tab::Recordings => looks(Icon::Recording, Role::Ok, false),
            _ => looks(Icon::Archive, Role::Ok, false),
        },
    })
}

/// Columns holding an id or a name: cyan.
const ID_COLUMNS: [&str; 8] = [
    "id",
    "stream",
    "session",
    "recording",
    "archive",
    "counter",
    "field",
    "kind",
];
/// Columns holding secondary text: dim.
const DIM_COLUMNS: [&str; 9] = [
    "type",
    "since mark",
    "first (UTC)",
    "last (UTC)",
    "started (UTC)",
    "stopped (UTC)",
    "source",
    "channel",
    "on disk",
];

/// The role of a cell of `column` in a row that looks like `row`.
#[must_use]
pub fn cell_role(column: &str, row: Option<RowLook>) -> Role {
    if let Some(r) = row
        && r.whole_row
    {
        return r.role;
    }
    if ID_COLUMNS.contains(&column) {
        Role::Id
    } else if DIM_COLUMNS.contains(&column) {
        Role::Dim
    } else {
        Role::Plain
    }
}

/// `text` padded to `width` cells with the padding outside the colour, so a
/// coloured and a plain line align alike.
fn pad(look: Look, role: Role, text: &str, width: usize, right: bool) -> String {
    let fill = " ".repeat(width.saturating_sub(text.chars().count()));
    let shown = look.paint(role, text);
    if right {
        format!("{fill}{shown}")
    } else {
        format!("{shown}{fill}")
    }
}

/// `table` as aligned text like [`Table::render`], dressed by `look`: bold
/// headers, coloured cells and, on a tab with status, an icon column first.
/// With no colour and no icon column it is exactly [`Table::render`].
#[must_use]
pub fn render_table(table: &Table, tab: Option<Tab>, look: &Look) -> String {
    if !look.color && look.gutter(tab) == 0 {
        return table.render();
    }
    let mut out = Vec::new();
    let _ = write_rows(&mut out, table, tab, *look, || table.rows.iter());
    String::from_utf8(out).unwrap_or_default()
}

/// Measure the widths with the first pass and write one aligned row at a time
/// on the second. Callers supply the same rows on both passes.
pub(crate) fn write_rows<I, R>(
    out: &mut impl std::io::Write,
    table: &Table,
    tab: Option<Tab>,
    look: Look,
    rows: impl Fn() -> I,
) -> std::io::Result<()>
where
    I: Iterator<Item = R>,
    R: AsRef<[String]>,
{
    let gutter = look.gutter(tab);
    let mut width: Vec<usize> = table.columns.iter().map(|c| c.chars().count()).collect();
    for row in rows() {
        for (w, c) in width.iter_mut().zip(row.as_ref()) {
            *w = (*w).max(c.chars().count());
        }
    }
    let mut line = |lead: String, cells: Vec<String>| {
        let mut text = lead;
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                text.push_str("  ");
            }
            text.push_str(c);
        }
        writeln!(out, "{}", text.trim_end())
    };
    let lead = |s: String| if gutter > 0 { format!("{s}  ") } else { s };
    let right = |i: usize| table.numeric.get(i).copied().unwrap_or(false);
    let last = width.len().saturating_sub(1);
    line(
        lead(" ".repeat(gutter)),
        table
            .columns
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let w = if i == last && !right(i) { 0 } else { width[i] };
                pad(look, Role::Header, name, w, right(i))
            })
            .collect(),
    )?;
    for row in rows() {
        let row = row.as_ref();
        let looked = tab.and_then(|t| row_look(t, &table.columns, row));
        let icon = match (look.icons, looked) {
            (Some(set), Some(l)) if gutter > 0 => set.painted(&look, l.icon, l.role),
            _ => " ".repeat(gutter),
        };
        line(
            lead(icon),
            row.iter()
                .enumerate()
                .map(|(i, c)| {
                    let name = table.columns.get(i).copied().unwrap_or("");
                    let w = if i == last && !right(i) { 0 } else { width[i] };
                    pad(look, cell_role(name, looked), c, w, right(i))
                })
                .collect(),
        )?;
    }
    Ok(())
}

/// The health verdict and its reasons as [`Health`]'s `Display` prints them,
/// dressed by `look`: an icon, and the verdict in its colour.
#[must_use]
pub fn health_text(health: &Health, look: &Look) -> String {
    if !look.color && look.icons.is_none() {
        return health.to_string();
    }
    let (role, icon) = verdict_look(health.verdict);
    let mut out = String::new();
    if let Some(set) = look.icons {
        out.push_str(&set.painted(look, icon, role));
        out.push(' ');
    }
    out.push_str(&look.paint(role, &health.verdict.to_string()));
    for r in &health.reasons {
        out.push_str("\n  ");
        out.push_str(r);
    }
    out
}

/// The role and icon of a verdict.
#[must_use]
pub const fn verdict_look(v: Verdict) -> (Role, Icon) {
    match v {
        Verdict::Ok => (Role::Ok, Icon::Ok),
        Verdict::Warn => (Role::Warn, Icon::Warning),
        Verdict::Alarm => (Role::Error, Icon::Error),
    }
}

/// A fixed-width table's header line, bold, after a blank icon column when
/// `tab` has one.
#[must_use]
pub fn fixed_header(look: &Look, tab: Option<Tab>, line: &str) -> String {
    let gutter = look.gutter(tab);
    let lead = if gutter > 0 {
        " ".repeat(gutter + 2)
    } else {
        String::new()
    };
    format!("{lead}{}", look.paint(Role::Header, line))
}

/// One row of a fixed-width table, dressed by `look`: the icon column, then
/// each cell in its role. `plain` is the row as [`crate::archive_dir::fixed_line`]
/// prints it, returned as it is when `look` is plain.
#[must_use]
pub fn fixed_row(
    look: &Look,
    tab: Tab,
    columns: &[(&str, usize, bool)],
    cells: &[String],
) -> String {
    let names: Vec<&str> = columns.iter().map(|c| c.0).collect();
    let looked = row_look(tab, &names, cells);
    let body = crate::archive_dir::fixed_line_with(columns, cells, |i, text| {
        look.paint(cell_role(names.get(i).copied().unwrap_or(""), looked), text)
    });
    let gutter = look.gutter(Some(tab));
    if gutter == 0 {
        return body;
    }
    let icon = match (look.icons, looked) {
        (Some(set), Some(l)) => set.painted(look, l.icon, l.role),
        _ => " ".repeat(gutter),
    };
    format!("{icon}  {body}")
}
