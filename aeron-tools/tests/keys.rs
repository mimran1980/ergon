//! T19: the key table gives every action a vim key and a plain key, each
//! producing the same action, and no key means two things.

use std::collections::HashMap;

use ergo_aeron_tools::{Action, KEYS, Key, KeyMap};

fn feed(seq: &[Key]) -> Option<Action> {
    let mut map = KeyMap::default();
    let mut last = None;
    for &k in seq {
        last = map.feed(k);
    }
    last
}

/// `c` / `F12` attaches a client, or detaches the one that is up: the `?`
/// page says both, not only the first.
#[test]
fn the_connect_key_help_says_it_attaches_and_detaches() {
    let help = KEYS
        .iter()
        .find(|b| b.action == Action::Connect)
        .map(|b| b.help)
        .unwrap_or_default();
    assert!(help.contains("attach"), "{help}");
    assert!(help.contains("detach"), "{help}");
    assert!(help.contains("asks first"), "{help}");
    // It also detaches a `--control` client with no archive in the counters,
    // so the line does not tie the key to one.
    assert!(!help.contains("in the counters"), "{help}");
}

#[test]
fn every_action_has_a_vim_key_and_a_plain_key_that_do_the_same() {
    for b in KEYS {
        assert!(!b.vim.is_empty(), "{:?} has no vim key", b.action);
        assert!(!b.plain.is_empty(), "{:?} has no plain key", b.action);
        for seq in b.vim {
            assert_eq!(feed(seq), Some(b.action), "vim {seq:?}");
        }
        for &k in b.plain {
            assert_eq!(feed(&[k]), Some(b.action), "plain {k:?}");
        }
    }
}

#[test]
fn no_key_or_sequence_is_bound_twice() {
    let mut seen: HashMap<Vec<Key>, Action> = HashMap::new();
    for b in KEYS {
        let keys = b
            .vim
            .iter()
            .map(|s| s.to_vec())
            .chain(b.plain.iter().map(|&k| vec![k]));
        for k in keys {
            if let Some(other) = seen.insert(k.clone(), b.action) {
                assert_eq!(
                    other, b.action,
                    "{k:?} bound to {other:?} and {:?}",
                    b.action
                );
            }
        }
    }
    // A single key never shadows the start of a sequence.
    let firsts: Vec<Key> = KEYS
        .iter()
        .flat_map(|b| b.vim.iter())
        .filter(|s| s.len() == 2)
        .map(|s| s[0])
        .collect();
    for f in firsts {
        assert!(!seen.contains_key(&vec![f]), "{f:?} is a key and a prefix");
    }
}

#[test]
fn the_table_covers_every_keyboard_action() {
    let keyboard = [
        Action::Up,
        Action::Down,
        Action::PageUp,
        Action::PageDown,
        Action::Top,
        Action::Bottom,
        Action::NextTab,
        Action::PrevTab,
        Action::Open,
        Action::Watch,
        Action::Interpret,
        Action::RawPayload,
        Action::Back,
        Action::Close,
        Action::Search,
        Action::NextMatch,
        Action::PrevMatch,
        Action::Pause,
        Action::Mark,
        Action::Sort,
        Action::Help,
        Action::History,
        Action::Related,
        Action::Follow,
        Action::DetailDown,
        Action::DetailUp,
        Action::Connect,
        Action::Writes,
        Action::Zoom,
        Action::Copy,
        Action::Mouse,
        Action::ArchiveStreams,
    ];
    for a in keyboard {
        assert!(KEYS.iter().any(|b| b.action == a), "{a:?} has no key");
    }
    assert_eq!(KEYS.len(), keyboard.len());
}

#[test]
fn a_broken_sequence_reads_the_second_key_alone() {
    let mut map = KeyMap::default();
    assert_eq!(map.feed(Key::Char('g')), None);
    assert_eq!(map.feed(Key::Char('j')), Some(Action::Down));
    assert_eq!(map.feed(Key::Char('g')), None);
    assert_eq!(map.feed(Key::Char('g')), Some(Action::Top));
    assert_eq!(map.feed(Key::Char('X')), None);
    assert_eq!(map.feed(Key::Char('g')), None);
    assert_eq!(map.feed(Key::Char('x')), Some(Action::RawPayload));
    assert_eq!(map.feed(Key::Char('G')), Some(Action::Bottom));
}
