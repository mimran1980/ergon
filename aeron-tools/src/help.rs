//! What `?` says: the keys of the shown tab, built from the same key table
//! the handlers read ([`KEYS`]), and the modes with how to move between them.
//!
//! A key's line is its [`Binding`], so a key with no help line, or a help
//! line with no key, cannot exist, and a test feeds each line's keys back to
//! [`crate::KeyMap`] to see they do what it says. Which tab a key is for is
//! the one hand-typed table here (`only_on`).

use crate::keys::{Binding, KEYS};
use crate::monitor::{Action, Posture};
use crate::tables::Tab;

/// One line of the key help: the keys and what they do.
pub type KeyLine = Binding;

/// The tabs a key is for, or `None` for a key that works on every tab.
const fn only_on(action: Action) -> Option<&'static [Tab]> {
    match action {
        Action::Watch => Some(&[Tab::Streams, Tab::Messages, Tab::Recordings]),
        Action::Interpret | Action::Zoom | Action::Copy => Some(&[Tab::Messages, Tab::Payload]),
        Action::RawPayload => Some(&[Tab::Streams, Tab::Messages, Tab::Payload]),
        Action::Related | Action::Follow | Action::Mark => Some(&[Tab::Counters]),
        Action::DetailUp | Action::DetailDown => Some(&[Tab::Counters, Tab::Streams]),
        Action::ArchiveStreams => Some(&[Tab::Streams]),
        _ => None,
    }
}

/// The keys that do something on `tab`, in the key table's order: those of
/// every tab, and those of this tab alone.
#[must_use]
pub fn keys(tab: Tab) -> Vec<KeyLine> {
    KEYS.iter()
        .filter(|b| only_on(b.action).is_none_or(|tabs| tabs.contains(&tab)))
        .copied()
        .collect()
}

/// One key line as text: vim keys, plain keys, what it does.
#[must_use]
pub fn text(line: &KeyLine) -> String {
    let vim: Vec<String> = line
        .vim
        .iter()
        .map(|seq| seq.iter().map(|k| k.name()).collect::<String>())
        .collect();
    let plain: Vec<String> = line.plain.iter().map(|k| k.name()).collect();
    format!(
        "{:<10} {:<16} {}",
        vim.join(" "),
        plain.join(" "),
        line.help
    )
}

/// The modes section: what the tool is now, what its other modes do to the
/// live system, and how to move between them. `safe`: safe mode is on, so
/// the modes that touch the live system are off.
#[must_use]
pub fn modes(posture: &Posture, safe: bool) -> Vec<String> {
    let mut lines = vec![format!("Mode now: {}", posture.mark())];
    match posture {
        Posture::Passive => {
            lines.push(
                "PASSIVE reads the driver's files only: no Aeron client, no subscription, so the driver and its publishers cannot tell."
                    .into(),
            );
            lines.push(
                "To CLIENT: c (F12) on an archive seen in the counters. It asks first; Enter attaches an Aeron client (a control session on the live driver and archive) and the top line says CLIENT. After a detach, c asks for a channel again."
                    .into(),
            );
        }
        Posture::Client { .. } => {
            lines.push(CLIENT_IS.into());
            lines.push(DETACH.into());
        }
        Posture::Embedded => {
            lines.push(EMBEDDED_IS.into());
            lines.push("To PASSIVE: quit, and start again without --embedded.".into());
        }
        Posture::EmbeddedClient { .. } => {
            lines.push(EMBEDDED_IS.into());
            lines.push(format!(
                "It also has an Aeron client, through its own driver. {CLIENT_IS}"
            ));
            lines.push(DETACH.into());
            lines.push("To PASSIVE: quit, and start again without --embedded.".into());
        }
    }
    if !matches!(posture, Posture::Embedded | Posture::EmbeddedClient { .. }) {
        lines.push(
            "To EMBEDDED: not from a running screen (it starts a driver of its own). Quit, then: ergo-aeron-tools --embedded --channel URI --stream N"
                .into(),
        );
    }
    if safe {
        lines.push(
            "Off in safe mode: CLIENT (c / F12, --control, replay), EMBEDDED and writes. Safe mode is not turned off from the screen: the lines on safe mode below say how to override it."
                .into(),
        );
    }
    lines
}

/// What the CLIENT mode is.
const CLIENT_IS: &str = "CLIENT is an Aeron client on the live driver: it adds a session to the driver and the archive, and the archive replays to it. Only read requests are sent. While its session is being made, or keeps failing, the top line says so.";

/// How the client is detached.
const DETACH: &str = "To drop the client: c (F12) asks to detach (also while it is connecting or failing, and for a run started with --control); Enter closes the client's sessions and any replay, and the top line says CLIENT until every reader has ended. Then c asks for a channel again.";

/// What the EMBEDDED mode is.
const EMBEDDED_IS: &str = "EMBEDDED runs a driver of its own and joins streams as a real receiver: a publisher with no other receiver is paced by it.";
