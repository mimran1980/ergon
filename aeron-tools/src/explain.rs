//! A counter explained as text and JSON.
//!
//! The catalogue's entry ([`crate::counter_docs`]) for it, the ids it carries
//! and what it links to ([`crate::links`]), in one form the terminal's detail
//! pane and the command line's `--explain` share.

use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use crate::counter_docs::explain;
use crate::links::{Link, Target, ids_of, related};
use crate::snapshot::Snapshot;
use crate::tables::clean;

/// Where a link's target is on screen, in words.
#[must_use]
pub fn target_text(t: &Target) -> String {
    match t {
        Target::Counter(id) => format!("Counters tab, counter {id}"),
        Target::Stream {
            stream_id,
            session_id,
            channel,
            ..
        } => {
            let on = channel
                .as_deref()
                .map_or_else(String::new, |c| format!(" on {c}"));
            format!("Streams tab, stream {stream_id} session {session_id}{on}")
        }
        Target::Recording(id) => format!("Recordings tab, recording {id}"),
    }
}

/// The links of counter `id` that lead somewhere, in link order: what the
/// jump keys step through.
#[must_use]
pub fn jumps(s: &Snapshot, id: i32) -> Vec<Target> {
    related(s, id)
        .into_iter()
        .filter_map(|l| l.target)
        .collect()
}

/// Counter `id` explained as (label, text) rows.
///
/// What it counts, what its value means, normal and worrying values, what to
/// check next, the ids it carries and what it links to. `cursor` is the jump
/// the keys are on, as an index into [`jumps`], marked in the list; `None`
/// marks nothing. Empty when `s` has no such counter.
#[must_use]
pub fn rows(s: &Snapshot, id: i32, cursor: Option<usize>) -> Vec<(String, String)> {
    let Some(c) = s.counters.iter().find(|c| c.id == id) else {
        return Vec::new();
    };
    let e = explain(c);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |label: &str, text: String| out.push((label.to_owned(), clean(&text)));
    add("counter", format!("{} ({})", e.name, e.class.word()));
    add("what", e.description.clone());
    add("meaning", e.meaning.clone());
    if let Some(v) = &e.value_text {
        add("value is", v.clone());
    }
    add("normal", e.normal.clone());
    add("worrying", e.worrying.clone());
    add("support", e.support.clone());
    for (k, v) in ids_of(s, id).pairs() {
        add(&k, v);
    }
    let mut jump = 0;
    for l in related(s, id) {
        let mut go = String::new();
        let mut mark = " ";
        if let Some(t) = &l.target {
            mark = ".";
            if cursor == Some(jump) {
                mark = ">";
                // Only the marked link says where the jump key goes.
                go = format!(" [f: {}]", target_text(t));
            }
            jump += 1;
        }
        add(&format!("{mark} {}", l.label), format!("{}{go}", l.text));
    }
    add("key holds", e.key);
    add("source", e.source);
    out
}

/// [`rows`] as text for the command line, one `label: text` line per row.
#[must_use]
pub fn text(s: &Snapshot, id: i32) -> String {
    let rows = rows(s, id, None);
    let width = rows
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (k, v) in rows {
        let _ = writeln!(out, "  {k:<width$}  {v}");
    }
    out
}

/// What `counters --explain` prints under the table: for each counter of
/// `shown` (a filtered read), a blank line, its id and label, and its
/// [`text`], read against `whole`.
#[must_use]
pub fn blocks(shown: &Snapshot, whole: &Snapshot) -> String {
    counter_blocks(shown, whole).collect()
}

pub(crate) fn counter_blocks<'a>(
    shown: &'a Snapshot,
    whole: &'a Snapshot,
) -> impl Iterator<Item = String> + 'a {
    shown
        .counters
        .iter()
        .take(MAX_EXPLAINED)
        .map(|c| {
            format!(
                "\ncounter {}: {}\n{}",
                c.id,
                clean(&c.label),
                text(whole, c.id)
            )
        })
        .chain(
            (shown.counters.len() > MAX_EXPLAINED)
                .then(|| format!("\n{}\n", cut_note(shown.counters.len()))),
        )
}

/// The most counters `--explain` explains in one read.
///
/// Each explanation looks through the other counters for its links and weighs
/// about a kilobyte, so a driver with tens of thousands of counters would
/// otherwise cost a quadratic amount of work and a hundred megabytes of text.
/// `--type`, `--stream` and `--channel` narrow what is shown.
pub const MAX_EXPLAINED: usize = 1000;

/// What to say when `shown` counters were more than [`MAX_EXPLAINED`].
#[must_use]
pub fn cut_note(shown: usize) -> String {
    format!(
        "explained the first {MAX_EXPLAINED} of {shown} counters: narrow the read with --type, --stream or --channel"
    )
}

/// The fields `--explain --json` adds to a counter's JSON object:
/// `description`, `meaning`, `normal`, `worrying`, `support`, `class`,
/// `explained_as`, `value_text`, `source`, `key`, `ids` and `related`.
#[must_use]
pub fn json_fields(s: &Snapshot, id: i32) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(c) = s.counters.iter().find(|c| c.id == id) else {
        return out;
    };
    let e = explain(c);
    let related: Vec<Link> = related(s, id);
    out.insert("description".into(), json!(clean(&e.description)));
    out.insert("meaning".into(), json!(clean(&e.meaning)));
    out.insert("normal".into(), json!(clean(&e.normal)));
    out.insert("worrying".into(), json!(clean(&e.worrying)));
    out.insert("support".into(), json!(clean(&e.support)));
    out.insert("class".into(), json!(e.class));
    out.insert("explained_as".into(), json!(clean(&e.name)));
    out.insert("value_text".into(), json!(e.value_text));
    out.insert("source".into(), json!(clean(&e.source)));
    out.insert("key".into(), json!(clean(&e.key)));
    out.insert("ids".into(), json!(ids_of(s, id)));
    out.insert("related".into(), json!(related));
    out
}

/// `values` (the Counters tab's JSON objects) with each counter's
/// [`json_fields`] added, read against `full`, the whole read: a counter's
/// owner and siblings are found even when a filter left them out of `values`.
#[must_use]
pub fn explained(values: Vec<Value>, full: &Snapshot) -> Vec<Value> {
    values
        .into_iter()
        .enumerate()
        .map(|(n, mut v)| {
            if n >= MAX_EXPLAINED {
                return v;
            }
            let id = v
                .get("id")
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok());
            if let (Some(id), Some(o)) = (id, v.as_object_mut()) {
                o.extend(json_fields(full, id));
            }
            v
        })
        .collect()
}
