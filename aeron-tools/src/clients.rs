//! What one read of the driver says about clients and channels: every id the
//! tool shows, resolved to what can be read beside it.
//!
//! The client behind a position counter is the counter's owner id; its name
//! and version are in its heartbeat counter's label. The driver's files carry
//! no process id. A channel is taken from the longest text any counter of the
//! same registration holds, as a counter's key and label cut long ones short.
//! Names and channels are the clients' own text, so every line is cleaned.
//! Nothing here reads a file: it all comes from the counters already read,
//! except the Streams detail's last message.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use crate::interpret::Interpreter;
use crate::links::{client_name, client_version, heartbeats, ids_for, owner_id};
use crate::log::Log;
use crate::messages::Schemas;
use crate::snapshot::{Counter, Snapshot};
use crate::streams::{
    ArchiveControl, ArchiveStreams, IPC_PREFIX, Stream, archive_channel, channel_identity,
    same_stream, stream_warning, streams,
};
use crate::tables::{Table, clean, utc};
use crate::tap::{Captured, PUBLISHER_POSITION, RECEIVER_POSITION, TapRequest};

const PUBLISHER_LIMIT: i32 = 1;
const RECEIVER_HWM: i32 = 3;
const SUBSCRIBER_POSITION: i32 = 4;
const SEND_CHANNEL_STATUS: i32 = 6;
const RECEIVE_CHANNEL_STATUS: i32 = 7;
const HEARTBEAT: i32 = 11;
/// Aeron's longest counter label: a channel that ends a label this long was
/// cut.
const LABEL_MOST: usize = 380;
/// The longest channel a stream position counter's key holds.
const KEY_CHANNEL_MOST: usize = 92;
/// The longest channel a channel status counter's key holds (the counter key
/// is 112 bytes, 4 of them the length).
const STATUS_KEY_CHANNEL_MOST: usize = 108;
/// Characters of the last message's reading the detail shows.
const LINE_SHOWN: usize = 300;

/// The Archive identification and whether Hide may omit the row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveClass {
    Other,
    Keep,
    Hideable,
}

impl ArchiveClass {
    pub(crate) fn identified(self) -> bool {
        self != Self::Other
    }
}

#[derive(Clone, Debug, Default)]
pub struct ArchiveMarks {
    pub(crate) rows: Vec<ArchiveClass>,
    pub(crate) identified: usize,
    pub(crate) hideable: usize,
}

/// The streams and their classification for one shown sample.
#[derive(Clone, Debug)]
pub struct ClassifiedStreams {
    pub(crate) streams: Vec<Stream>,
    pub(crate) marks: ArchiveMarks,
}

impl ClassifiedStreams {
    pub(crate) fn new(s: &Snapshot, pairs: &[ArchiveControl]) -> Self {
        let streams = streams(s);
        let marks = Names::new(s).classify_archive(&streams, pairs);
        Self { streams, marks }
    }
}

/// Stable partition for Bottom, using the cached classification in each pass.
pub fn archive_order<'a>(
    streams: &'a [Stream],
    marks: &'a [ArchiveClass],
    mode: ArchiveStreams,
) -> impl Iterator<Item = (&'a Stream, ArchiveClass)> {
    let rows = move || {
        streams
            .iter()
            .enumerate()
            .map(|(i, st)| (st, marks.get(i).copied().unwrap_or(ArchiveClass::Other)))
    };
    rows()
        .filter(move |(_, class)| match mode {
            ArchiveStreams::Show => true,
            ArchiveStreams::Bottom => !class.identified(),
            ArchiveStreams::Hide => *class != ArchiveClass::Hideable,
        })
        .chain(
            (mode == ArchiveStreams::Bottom)
                .then(rows)
                .into_iter()
                .flatten()
                .filter(|(_, class)| class.identified()),
        )
}

#[derive(Default)]
struct ArchiveEvidence {
    owners: HashSet<i64>,
    recorded: HashSet<(i32, i32)>,
    /// More than one log behind a grouped Streams row gives `None`.
    logs: HashMap<(i32, i32, String), Option<i64>>,
}

impl ArchiveEvidence {
    fn new(who: &Names<'_>) -> Self {
        let mut evidence = Self::default();
        for c in &who.s.counters {
            match c.type_id {
                crate::archive::RECORDING_POSITION_TYPE => {
                    let ids = ids_for(who.s, c);
                    evidence.recorded.extend(ids.stream_id.zip(ids.session_id));
                }
                // Archive error, control-session count and duty-cycle/I/O gauges.
                101..=112 => {
                    let ids = ids_for(who.s, c);
                    let archive_id = who
                        .live_name(ids.owner_id)
                        .and_then(|name| name.strip_prefix("archive archiveId="))
                        .and_then(|n| n.parse::<i64>().ok());
                    if archive_id.is_some() && archive_id == ids.archive_id {
                        evidence.owners.extend(ids.owner_id);
                    }
                }
                _ => {}
            }
        }
        if !evidence.owners.is_empty() {
            for c in &who.s.counters {
                if matches!(
                    c.type_id,
                    PUBLISHER_POSITION | PUBLISHER_LIMIT | RECEIVER_POSITION | RECEIVER_HWM
                ) && let Some(k) = &c.stream
                {
                    evidence
                        .logs
                        .entry((k.stream_id, k.session_id, channel_identity(&k.channel)))
                        .and_modify(|id| {
                            if *id != Some(k.registration_id) {
                                *id = None;
                            }
                        })
                        .or_insert(Some(k.registration_id));
                }
            }
        }
        evidence
    }

    fn identifies(&self, who: &Names<'_>, st: &Stream, pairs: Option<&HashSet<&str>>) -> bool {
        if self.recorded.contains(&(st.stream_id, st.session_id))
            || st.channel.len() >= KEY_CHANNEL_MOST
            || (st.publisher.is_some() && st.receiver.is_some())
        {
            return false;
        }
        let publisher = who.publisher(st);
        if let Some(p) = st.publisher {
            let conflicting = [PUBLISHER_POSITION, PUBLISHER_LIMIT]
                .into_iter()
                .filter_map(|kind| who.owner(who.counter(st, &[kind], p.registration_id)))
                .any(|owner| Some(owner) != publisher);
            if conflicting {
                return false;
            }
        }
        let published_by_archive = publisher.is_some_and(|id| self.owners.contains(&id));
        (published_by_archive || self.control_request(who, st, publisher, pairs))
            && self
                .logs
                .get(&(st.stream_id, st.session_id, channel_identity(&st.channel)))
                .is_some_and(Option::is_some)
    }

    fn control_request(
        &self,
        who: &Names<'_>,
        st: &Stream,
        publisher: Option<i64>,
        pairs: Option<&HashSet<&str>>,
    ) -> bool {
        let Some(pairs) = pairs else { return false };
        if st.publisher.is_some() && who.live_name(publisher) != Some("archive-client") {
            return false;
        }
        if st.publisher.is_none() && st.receiver.is_none() {
            return false;
        }
        let Some(channel) = archive_channel(&st.channel).filter(|ch| pairs.contains(ch.as_str()))
        else {
            return false;
        };
        st.subscribers.iter().filter(|sub| !sub.spy).any(|sub| {
            let c = who.counter(st, &[SUBSCRIBER_POSITION], sub.registration_id);
            who.owner(c).is_some_and(|id| self.owners.contains(&id))
                && c.and_then(|c| c.stream.as_ref()).is_some_and(|key| {
                    key.channel.len() < KEY_CHANNEL_MOST
                        && archive_channel(&key.channel).as_ref() == Some(&channel)
                })
        })
    }
}

fn archive_row_needs_attention(st: &Stream) -> bool {
    let stopped = st.publisher.is_some_and(|p| {
        p.position
            .zip(p.limit)
            .is_none_or(|(pos, limit)| pos >= limit)
    });
    stopped
        || stream_warning(
            st.headroom_pct,
            st.publisher.is_some_and(|p| p.position.is_some()),
            st.channel.starts_with(IPC_PREFIX),
            st.subscribers.is_empty(),
        )
        .is_some()
}

/// A channel URI, and whether every counter holding it cut it short.
#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub text: String,
    pub cut: bool,
}

impl Channel {
    /// The `alias=` parameter, saying so when the cut may have taken it or
    /// part of it.
    pub fn alias(&self) -> Option<String> {
        let params = self.text.split_once('?').map_or("", |(_, p)| p);
        let mut all = params.split('|').peekable();
        while let Some(param) = all.next() {
            if let Some(value) = param.strip_prefix("alias=") {
                // What follows a cut alias is not known; an empty one that
                // is followed by another parameter names nothing.
                return if self.cut && all.peek().is_none() {
                    Some(format!("{}.. (cut)", clean(value)))
                } else if value.is_empty() {
                    None
                } else {
                    Some(clean(value))
                };
            }
        }
        self.cut.then(|| "(channel cut short)".to_owned())
    }

    /// The URI, marked when it was cut.
    fn shown(&self) -> String {
        if self.cut {
            format!("{} (cut short)", clean(&self.text))
        } else {
            clean(&self.text)
        }
    }
}

/// An alias in brackets; one that is already a bracketed note (`(channel cut
/// short)`) is left as it is.
fn bracketed(alias: &str) -> String {
    if alias.starts_with('(') {
        alias.to_owned()
    } else {
        format!("({alias})")
    }
}

/// The channel a label names, if any: from `aeron` to the next space.
fn labelled(label: &str) -> Option<Channel> {
    let from = label.find("aeron-spy:").or_else(|| label.find("aeron:"))?;
    let rest = label.get(from..)?;
    let text = rest.split(' ').next().unwrap_or(rest);
    Some(Channel {
        text: text.to_owned(),
        cut: label.len() + 1 >= LABEL_MOST && text.len() == rest.len(),
    })
}

/// A stream position counter's key: type, registration, session and stream.
type PositionKey = (i32, i64, i32, i32);

/// One read's heartbeats, channels, owners and position counters, indexed
/// once so a busy driver is not searched again for each row.
pub struct Names<'a> {
    s: &'a Snapshot,
    beats: HashMap<i64, &'a Counter>,
    positions: HashMap<PositionKey, &'a Counter>,
    /// By registration id.
    channels: HashMap<i64, Channel>,
    /// The client behind a registration id.
    owners: HashMap<i64, i64>,
    /// A channel status counter's registration id, by its counter id.
    statuses: HashMap<i32, i64>,
    /// A network image's registration id, by session, stream and channel
    /// identity (two images may share the ids on different endpoints).
    images: HashMap<(i32, i32, String), i64>,
}

impl<'a> Names<'a> {
    pub fn new(s: &'a Snapshot) -> Self {
        let mut names = Self {
            s,
            beats: heartbeats(s),
            positions: HashMap::new(),
            channels: HashMap::new(),
            owners: HashMap::new(),
            statuses: HashMap::new(),
            images: HashMap::new(),
        };
        for c in &s.counters {
            if let Some(k) = &c.stream {
                let key = (c.type_id, k.registration_id, k.session_id, k.stream_id);
                names.positions.insert(key, c);
                if matches!(c.type_id, RECEIVER_HWM | RECEIVER_POSITION) {
                    names.images.insert(
                        (k.session_id, k.stream_id, channel_identity(&k.channel)),
                        k.registration_id,
                    );
                }
            }
            let ids = ids_for(s, c);
            let Some(reg) = ids.registration_id.filter(|_| c.type_id != HEARTBEAT) else {
                continue;
            };
            if matches!(c.type_id, SEND_CHANNEL_STATUS | RECEIVE_CHANNEL_STATUS) {
                names.statuses.insert(c.id, reg);
            }
            if let Some(owner) = ids.owner_id {
                names.owners.entry(reg).or_insert(owner);
            }
            // A stream position's key holds 92 bytes of channel, a channel
            // status key 108: the channel is cut when it fills its key.
            // A recording position's channel comes from its label (cut, if
            // at all, as `labelled` says), not from a key.
            let most = if c.type_id == crate::archive::RECORDING_POSITION_TYPE {
                usize::MAX
            } else if ids.stream_id.is_some() {
                KEY_CHANNEL_MOST
            } else {
                STATUS_KEY_CHANNEL_MOST
            };
            let key = ids.channel.map(|text| Channel {
                cut: text.len() >= most,
                text,
            });
            for found in [key, labelled(&c.label)].into_iter().flatten() {
                let held = names.channels.entry(reg).or_default();
                // The longest text wins; at the same length the uncut one.
                if (found.text.len(), !found.cut) > (held.text.len(), !held.cut) {
                    *held = found;
                }
            }
        }
        names
    }

    /// `st`'s counter of the first of `types` that `registration_id` has.
    fn counter(&self, st: &Stream, types: &[i32], registration_id: i64) -> Option<&'a Counter> {
        types.iter().find_map(|&t| {
            let key = (t, registration_id, st.session_id, st.stream_id);
            self.positions.get(&key).copied()
        })
    }

    pub fn publisher(&self, st: &Stream) -> Option<i64> {
        let p = st.publisher?;
        // Either counter may be the one that names its owner.
        [PUBLISHER_POSITION, PUBLISHER_LIMIT]
            .iter()
            .find_map(|&t| self.owner(self.counter(st, &[t], p.registration_id)))
    }

    fn live_name(&self, owner: Option<i64>) -> Option<&str> {
        let beat = self.beat(owner)?;
        let age = self.s.taken_ms.saturating_sub(beat.value).max(0);
        let timeout = self.s.driver.client_liveness_timeout_ns / 1_000_000;
        (beat.value > 0 && (0..timeout).contains(&age))
            .then(|| client_name(&beat.label))
            .flatten()
    }

    pub(crate) fn classify_archive(
        &self,
        streams: &[Stream],
        controls: &[ArchiveControl],
    ) -> ArchiveMarks {
        let mut marks = ArchiveMarks::default();
        if self
            .s
            .notes
            .iter()
            .any(|note| note.starts_with("partial data: counter"))
        {
            return marks;
        }
        let evidence = ArchiveEvidence::new(self);
        if evidence.owners.is_empty() {
            return marks;
        }
        let mut pairs: HashMap<i32, HashSet<&str>> = HashMap::new();
        if controls.is_empty() {
            pairs
                .entry(crate::archive::DEFAULT_CONTROL_STREAM)
                .or_default()
                .insert(IPC_PREFIX);
        } else {
            for pair in controls {
                pairs
                    .entry(pair.stream_id)
                    .or_default()
                    .insert(&pair.channel);
            }
        }
        marks.rows = streams
            .iter()
            .map(|st| {
                if !evidence.identifies(self, st, pairs.get(&st.stream_id)) {
                    return ArchiveClass::Other;
                }
                marks.identified += 1;
                if archive_row_needs_attention(st) {
                    ArchiveClass::Keep
                } else {
                    marks.hideable += 1;
                    ArchiveClass::Hideable
                }
            })
            .collect();
        marks
    }

    pub fn subscriber(&self, st: &Stream, registration_id: i64) -> Option<i64> {
        self.owner(self.counter(st, &[SUBSCRIBER_POSITION], registration_id))
    }

    fn owner(&self, c: Option<&Counter>) -> Option<i64> {
        c.and_then(|c| owner_id(self.s, c))
    }

    fn beat(&self, client: Option<i64>) -> Option<&'a Counter> {
        client.and_then(|id| self.beats.get(&id).copied())
    }

    /// The client's name, when its heartbeat's label carries one.
    pub fn name(&self, client: i64) -> Option<String> {
        self.beat(Some(client))
            .and_then(|b| client_name(&b.label))
            .map(clean)
    }

    /// `ID NAME`, or the id alone: the id is never replaced, and being first
    /// it is what a narrow column keeps.
    pub fn client(&self, client: Option<i64>) -> String {
        client.map_or_else(
            || "unknown".into(),
            |id| {
                self.name(id)
                    .map_or_else(|| id.to_string(), |name| format!("{id} {name}"))
            },
        )
    }

    /// `client N (name version)`, saying what is not known.
    fn long(&self, client: Option<i64>) -> String {
        let Some(id) = client else {
            return "client unknown".into();
        };
        let label = self.beat(client).map(|b| b.label.as_str());
        let about = match (label.and_then(client_name), label.and_then(client_version)) {
            (Some(name), Some(version)) => format!("{name} {version}"),
            (Some(name), None) => format!("{name}, version unknown"),
            (None, Some(version)) => format!("no name, {version}"),
            (None, None) => "name and version unknown".into(),
        };
        clean(&format!("client {id} ({about})"))
    }

    /// How long before this read the client last said it was alive.
    fn heartbeat(&self, client: Option<i64>) -> String {
        self.beat(client).map_or_else(
            || "heartbeat unknown".into(),
            |b| {
                let ms = self.s.taken_ms.saturating_sub(b.value).max(0);
                format!("heartbeat {}.{} s", ms / 1000, ms % 1000 / 100)
            },
        )
    }

    /// The channel of the publication, subscription or image `st` is named
    /// by: the publisher's, else the first subscriber's that has one.
    pub fn channel_of(&self, st: &Stream) -> Channel {
        st.publisher
            .map(|p| p.registration_id)
            .into_iter()
            .chain(
                self.images
                    .get(&(st.session_id, st.stream_id, channel_identity(&st.channel)))
                    .copied(),
            )
            .chain(st.subscribers.iter().map(|s| s.registration_id))
            .find_map(|reg| self.channels.get(&reg))
            .cloned()
            .unwrap_or_else(|| Channel {
                text: st.channel.clone(),
                cut: false,
            })
    }

    /// The subscribers as [`Self::client`] names them.
    pub fn subscribers(&self, st: &Stream) -> String {
        let names: Vec<String> = st
            .subscribers
            .iter()
            .take(crate::budget::ENRICHMENT)
            .map(|sub| self.client(self.subscriber(st, sub.registration_id)))
            .collect();
        if names.is_empty() {
            "none".into()
        } else if names.len() < st.subscribers.len() {
            format!("{}, …", names.join(", "))
        } else {
            names.join(", ")
        }
    }

    /// The client a counter belongs to: its owner, else the owner of its
    /// registration, else for a heartbeat the client it beats for.
    pub fn client_of(&self, c: &Counter) -> Option<i64> {
        let ids = ids_for(self.s, c);
        ids.client_id.or(ids.owner_id).or_else(|| {
            ids.registration_id
                .and_then(|reg| self.owners.get(&reg).copied())
        })
    }

    /// The channel behind a counter: its registration's, or for a local
    /// socket address its channel status's.
    pub fn channel_for(&self, c: &Counter) -> Option<Channel> {
        let ids = ids_for(self.s, c);
        let registration = ids
            .channel_status_id
            .and_then(|id| self.statuses.get(&id).copied())
            .or(ids.registration_id);
        registration
            .and_then(|reg| self.channels.get(&reg).cloned())
            .or_else(|| ids.channel.map(|text| Channel { text, cut: false }))
    }

    /// What a counter's ids stand for, in one short line: stream and session,
    /// alias, recording, archive, cluster and client, as far as it has them.
    /// Empty when neither an alias nor a client resolves, as the label then
    /// has all there is (the driver's system counters among them).
    pub fn context(&self, c: &Counter) -> String {
        if c.type_id == 0 {
            return String::new();
        }
        let ids = ids_for(self.s, c);
        let alias = self.channel_for(c).and_then(|ch| ch.alias());
        let client = self.client_of(c);
        if alias.is_none() && client.is_none() {
            return String::new();
        }
        let mut parts = Vec::new();
        if let Some(stream) = ids.stream_id {
            let session = ids.session_id.map_or_else(String::new, |s| format!("/{s}"));
            parts.push(format!("stream {stream}{session}"));
        }
        if let Some(alias) = alias {
            parts.push(bracketed(&alias));
        }
        let mut id = |name: &str, value: Option<String>| {
            if let Some(v) = value {
                parts.push(format!("{name} {v}"));
            }
        };
        id("recording", ids.recording_id.map(|v| v.to_string()));
        id("archive", ids.archive_id.map(|v| v.to_string()));
        id(
            "control session",
            ids.control_session_id.map(|v| v.to_string()),
        );
        id("cluster", ids.cluster_id.map(|v| v.to_string()));
        id("service", ids.service_id.map(|v| v.to_string()));
        id(
            "cluster session",
            ids.cluster_session_id.map(|v| v.to_string()),
        );
        if let Some(client) = client {
            let by = if ids.client_id.is_some() {
                "client"
            } else {
                "by"
            };
            parts.push(format!("{by} {}", self.client(Some(client))));
        }
        parts.join(" ")
    }

    /// A bounded set of channel aliases and client or registration IDs
    /// mentioned in an error, and whether more were found.
    pub fn mentioned(&self, text: &str) -> (String, bool) {
        let mut found = BTreeSet::new();
        for word in text.split(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'')
        }) {
            if found.len() > crate::budget::ENRICHMENT {
                break;
            }
            if let Some(alias) = labelled(word).and_then(|c| c.alias()) {
                found.insert(bracketed(&alias));
            }
            let Some((key, value)) = word.split_once('=') else {
                continue;
            };
            let Ok(id) = value.trim_end_matches(['.', ':', ']']).parse::<i64>() else {
                continue;
            };
            let key = key.to_ascii_lowercase().replace('_', "");
            if key.ends_with("clientid") && self.beats.contains_key(&id) {
                found.insert(format!("client {}", self.client(Some(id))));
            } else if key.ends_with("registrationid") {
                let alias = self
                    .channels
                    .get(&id)
                    .and_then(Channel::alias)
                    .map(|a| bracketed(&a));
                let by = self
                    .owners
                    .get(&id)
                    .map(|&owner| format!("by {}", self.client(Some(owner))));
                let both: Vec<String> = alias.into_iter().chain(by).collect();
                if !both.is_empty() {
                    found.insert(both.join(" "));
                }
            }
        }
        let cut = found.len() > crate::budget::ENRICHMENT;
        let context = found
            .into_iter()
            .take(crate::budget::ENRICHMENT)
            .collect::<Vec<_>>()
            .join(", ");
        (context, cut)
    }
}

fn position(p: Option<i64>) -> String {
    p.map_or_else(|| "pos unknown".into(), |p| format!("pos {p}"))
}

/// The Streams detail's clients: the publisher, then each subscriber, as
/// label and value pairs (an empty label continues the one above).
pub fn client_rows(who: &Names<'_>, st: &Stream) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut row = |label: &str, value: String| rows.push((label.to_owned(), value));
    if let Some(p) = st.publisher {
        let client = who.publisher(st);
        row(
            "publisher",
            format!("reg {}  {}", p.registration_id, who.long(client)),
        );
        row(
            "",
            format!("{}  {}", position(p.position), who.heartbeat(client)),
        );
    } else if let Some(r) = st.receiver {
        row("publisher", "not on this driver (a received image)".into());
        row("", format!("received to {}", position(r.position)));
    } else {
        row("publisher", "unknown".into());
    }
    if st.subscribers.is_empty() {
        row("subscriber", "none".into());
    }
    for sub in st.subscribers.iter().take(crate::budget::ENRICHMENT) {
        let client = who.subscriber(st, sub.registration_id);
        let behind = st.behind(sub);
        // Alone and caught up, "slowest" would say nothing.
        let slowest = st.slowest == Some(sub.registration_id)
            && (st.subscribers.len() > 1 || behind.is_some_and(|b| b > 0));
        row(
            "subscriber",
            format!("reg {}  {}", sub.registration_id, who.long(client)),
        );
        row(
            "",
            format!(
                "pos {}  behind {}  {}{}",
                sub.position,
                behind.map_or_else(|| "unknown".into(), |b| b.to_string()),
                who.heartbeat(client),
                if slowest { "  SLOWEST" } else { "" },
            ),
        );
    }
    if st.subscribers.len() > crate::budget::ENRICHMENT {
        row("subscriber", crate::budget::cut("subscriber details"));
    }
    rows
}

/// The Streams detail's channel and alias, ahead of the clients.
pub fn channel_rows(who: &Names<'_>, st: &Stream) -> Vec<(String, String)> {
    let channel = who.channel_of(st);
    let mut rows = vec![("channel".to_owned(), channel.shown())];
    if let Some(alias) = channel.alias() {
        rows.push(("alias".to_owned(), alias));
    }
    rows
}

/// The position counter of `st` and the log folder it names: the
/// publication's, else the image's, as the tap chooses. Two channels can
/// share a session and a stream id: only this one's counts.
fn head_of<'a>(s: &'a Snapshot, st: &Stream) -> Option<(&'a Counter, i64, &'static str)> {
    let head = |wanted: i32| {
        s.counters.iter().find_map(|c| {
            let k = c.stream.as_ref().filter(|k| {
                c.type_id == wanted
                    && k.session_id == st.session_id
                    && k.stream_id == st.stream_id
                    && same_stream(&k.channel, &st.channel)
            })?;
            Some((c, k.registration_id))
        })
    };
    head(PUBLISHER_POSITION)
        .map(|(c, id)| (c, id, "publications"))
        .or_else(|| head(RECEIVER_POSITION).map(|(c, id)| (c, id, "images")))
}

/// The log part of `st`'s detail: the newest message, read from its log
/// file below the position this read of the driver gives it, with no client,
/// then the log's main fields. The log is opened once, and only when it
/// names the registration the counters give.
///
/// The message rows are [`client_rows`]'s: position, time of the read and
/// length, then the decoded line (the bytes without a schema); or why there
/// is none. With `read_message` false (production safe mode) no message is
/// read: the log's 352-byte header gives the fields, and the row says so.
/// With `raw`, the message is shown as a capped hex and ASCII dump.
pub fn log_rows(
    s: &Snapshot,
    st: &Stream,
    schemas: Schemas<'_>,
    interpreter: Option<&Interpreter>,
    read_message: bool,
    raw: bool,
) -> Vec<(String, String)> {
    let all = (String::new(), "(w: all messages)".to_owned());
    let Some((head, registration_id, folder)) = head_of(s, st) else {
        let none = "unknown: no position counter".into();
        return vec![("last message".to_owned(), none), all];
    };
    // A read that is old, or held while the driver restarted, names logs of
    // a driver that is gone: a registration id is only unique within one
    // driver's life, so a log of the same name may be another publication's.
    if let Some(now) = crate::cnc::start_ms(Path::new(&s.driver.dir))
        && now != s.driver.start_ms
    {
        let why = "the driver restarted since this read: read again".to_owned();
        return vec![
            ("last message".to_owned(), why.clone()),
            all,
            ("log".to_owned(), why),
        ];
    }
    let path = Path::new(&s.driver.dir)
        .join(folder)
        .join(format!("{registration_id}.logbuffer"));
    let opened = Log::open(&path).and_then(|log| {
        // A driver that restarted in the directory can leave a file of the
        // same name that holds another publication.
        if log.metadata().correlation_id == registration_id {
            return Ok(log);
        }
        Err(crate::tap::TapError::File {
            path: path.display().to_string(),
            reason: format!(
                "its metadata names registration id {}, not {registration_id}",
                log.metadata().correlation_id
            ),
        })
    });
    let mut log = match opened {
        Ok(log) => log,
        Err(e) => {
            let why = clean(&e.to_string());
            return vec![
                ("last message".to_owned(), why.clone()),
                all,
                ("log".to_owned(), why),
            ];
        }
    };
    let mut rows = if !read_message {
        vec![(
            "last message".to_owned(),
            "not read in production (w reads it after asking)".to_owned(),
        )]
    } else if head.value == 0 {
        vec![("last message".to_owned(), "none yet".to_owned())]
    } else {
        message_rows(s, st, &mut log, head.value, schemas, interpreter, raw)
    };
    rows.push(all);
    rows.extend(crate::log::log_fields(&log));
    rows
}

/// [`log_rows`]'s message part: the newest message of `log` below `end`.
fn message_rows(
    s: &Snapshot,
    st: &Stream,
    log: &mut Log,
    end: i64,
    schemas: Schemas<'_>,
    interpreter: Option<&Interpreter>,
    raw: bool,
) -> Vec<(String, String)> {
    let one = |value: String| vec![("last message".to_owned(), value)];
    match log.last_message(end) {
        Err(e) => one(clean(&e.to_string())),
        Ok(None) => one(
            "not in the log: cleaned by the driver once every subscriber had read it, or too far back"
                .into(),
        ),
        Ok(Some((at, bytes))) => {
            let length = bytes.len();
            let time = utc(s.taken_ms);
            let time = time.split_once(' ').map_or("", |(_, t)| t);
            let location = format!("pos {at}  {time} UTC  {length} B");
            let text = if raw {
                Some(crate::payload::raw(&bytes, length))
            } else {
                crate::payload::json(&bytes).map(|json| format!("{json:#}"))
            };
            if let Some(text) = text {
                let mut rows = one(location);
                let mut lines = text.lines();
                rows.extend(lines.by_ref().take(16).map(|line| {
                    let mut shown: String = line.chars().take(LINE_SHOWN).collect();
                    if shown.len() < line.len() {
                        shown.push_str(" [truncated]");
                    }
                    (String::new(), clean(&shown))
                }));
                if lines.next().is_some() {
                    rows.push((String::new(), "[truncated]".to_owned()));
                }
                return rows;
            }
            let message = Captured {
                position: at,
                session_id: st.session_id,
                stream_id: st.stream_id,
                bytes,
            };
            // As on the Messages tab: the row is read from the message's
            // first `DECODE_INPUT` bytes, and says so when it is longer.
            let decoded = crate::messages::decode_with(schemas, interpreter, message, s.taken_ms);
            let mut line: String = decoded.line.chars().take(LINE_SHOWN).collect();
            if line.len() < decoded.line.len() {
                line.push_str(" ..");
            }
            // The line is cut to `LINE_SHOWN`, which can take the row's own
            // `[first N bytes read]`: say it here too.
            let read = if length > crate::budget::DECODE_INPUT {
                format!(" (read from its first {} B)", crate::budget::DECODE_INPUT)
            } else {
                String::new()
            };
            let mut rows = one(format!("{location}{read}"));
            rows.push((String::new(), line));
            rows
        }
    }
}

/// The stream picker's table: every stream of the driver with its alias and
/// its publisher's and subscribers' clients, and each row's stream and
/// tap request, with the Archive streams arranged and the hidden candidates counted.
pub fn picker_table(
    s: &Snapshot,
    classified: &ClassifiedStreams,
    mode: ArchiveStreams,
) -> (Table, Vec<TapRequest>, usize) {
    let who = Names::new(s);
    let order = if mode == ArchiveStreams::Hide {
        ArchiveStreams::Show
    } else {
        mode
    };
    let mut table = Table {
        columns: vec![
            "stream",
            "session",
            "alias",
            "publisher",
            "subscribers",
            "channel",
        ],
        numeric: vec![true, true, false, false, false, false],
        rows: Vec::new(),
    };
    let mut requests = Vec::new();
    let mut hidden = 0;
    for (st, class) in archive_order(&classified.streams, &classified.marks.rows, order) {
        // Only a publication or an image has the log. An IPC publication also
        // needs its limit counter for the tap to read safely.
        let ipc = st.channel.starts_with(IPC_PREFIX);
        if !(st
            .publisher
            .is_some_and(|p| p.position.is_some() && (!ipc || p.limit.is_some()))
            || st.receiver.is_some_and(|r| r.position.is_some()))
        {
            continue;
        }
        if mode == ArchiveStreams::Hide && class == ArchiveClass::Hideable {
            hidden += 1;
            continue;
        }
        let channel = who.channel_of(st);
        requests.push(TapRequest {
            stream_id: st.stream_id,
            session_id: st.session_id,
            channel: Some(st.channel.clone()),
        });
        table.rows.push(vec![
            st.stream_id.to_string(),
            st.session_id.to_string(),
            channel.alias().unwrap_or_else(|| "-".into()),
            if st.publisher.is_some() {
                who.client(who.publisher(st))
            } else {
                "not on this driver".into()
            },
            who.subscribers(st),
            channel.shown(),
        ]);
    }
    (table, requests, hidden)
}

/// `1002 (orders)  pub 7 md-writer | subs 9 recorder, 3`: the clients of the
/// tapped stream on its selected channel, if given.
pub fn header(s: &Snapshot, tap: &TapRequest) -> String {
    let stream_id = tap.stream_id;
    let found = streams(s)
        .into_iter()
        .filter(|st| {
            st.stream_id == stream_id
                && st.session_id == tap.session_id
                && tap
                    .channel
                    .as_deref()
                    .is_none_or(|ch| same_stream(&st.channel, ch))
        })
        .min_by_key(|st| st.publisher.is_none());
    let Some(st) = found.as_ref() else {
        return format!("{stream_id}  not on the driver any more");
    };
    let who = Names::new(s);
    let alias = who
        .channel_of(st)
        .alias()
        .map_or_else(String::new, |a| format!(" ({a})"));
    let publisher = if st.publisher.is_some() {
        who.client(who.publisher(st))
    } else {
        "not on this driver".into()
    };
    format!(
        "{stream_id}{alias}  pub {publisher} | subs {}",
        who.subscribers(st)
    )
}
