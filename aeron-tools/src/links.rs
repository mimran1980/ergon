//! What a counter links to.
//!
//! The client that owns it, the stream, channel, recording, archive or
//! cluster it belongs to, and the counters beside it (with the gaps between
//! positions computed), all from one read.
//!
//! A counter carries ids in its key, its registration id and its owner id
//! ([`Snapshot::details`]); the layout of the key follows from the counter's
//! type id ([`crate::counter_docs::KeyLayout`]). Nothing here fails: a key
//! cut short or of a layout this tool does not know gives no ids, and an
//! owner that no longer exists is a link that says so.

use serde::Serialize;

use crate::counter_docs::{KeyLayout, doc, explain, system_doc};
use crate::snapshot::{Counter, Snapshot, stream_key};
use crate::streams::IPC_PREFIX;
use crate::tables::clean;

/// The most counters a heartbeat lists as owned by its client.
const OWNED_SHOWN: usize = 8;
const MAX_LINKS: usize = 24;
const LINK_BYTES: usize = 16 << 10;

#[derive(Default)]
struct Links {
    items: Vec<Link>,
    bytes: usize,
    cut: bool,
}

impl Links {
    fn push(&mut self, item: Link) {
        let channel = match &item.target {
            Some(Target::Stream {
                channel: Some(c), ..
            }) => c.len(),
            _ => 0,
        };
        self.bytes += item.label.len() + item.text.len() + channel;
        if self.items.len() == MAX_LINKS || self.bytes > LINK_BYTES {
            self.cut = true;
        } else if !self.cut {
            self.items.push(item);
        }
    }
}

/// Spy subscriptions name the publication's channel with this prefix.
const SPY_PREFIX: &str = "aeron-spy:";

const HEARTBEAT: i32 = 11;
const PUBLISHER_LIMIT: i32 = 1;
const SENDER_POSITION: i32 = 2;
const RECEIVER_HWM: i32 = 3;
const SUBSCRIBER_POSITION: i32 = 4;
const RECEIVER_POSITION: i32 = 5;
const SEND_CHANNEL_STATUS: i32 = 6;
const RECEIVE_CHANNEL_STATUS: i32 = 7;
const SENDER_LIMIT: i32 = 9;
const PUBLISHER_POSITION: i32 = 12;
const LOCAL_SOCKET_ADDRESS: i32 = 14;
const RECORDING_POSITION: i32 = 100;

/// Where a link leads on screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Target {
    /// Another counter, by its id (the Counters tab).
    Counter(i32),
    /// A stream (the Streams tab).
    Stream {
        /// Stream id.
        stream_id: i32,
        /// Session id.
        session_id: i32,
        /// Whether it is an IPC stream rather than a network one.
        ipc: bool,
        /// The channel that tells two streams with the same session id and
        /// stream id apart: the transport and the endpoint. `None` when the
        /// counter names no channel.
        channel: Option<String>,
    },
    /// A recording, by its id (the Recordings and Archive dir tabs).
    Recording(i64),
}

/// One thing a counter is related to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Link {
    /// How it is related: `owner`, `stream`, `sibling`, `lag`, ...
    pub label: String,
    /// What it is, in one line, safe to print.
    pub text: String,
    /// Where to jump to; `None` for a fact, or an entity that is gone.
    pub target: Option<Target>,
}

fn link(label: &str, text: impl AsRef<str>, target: Option<Target>) -> Link {
    Link {
        label: label.to_owned(),
        text: clean(text.as_ref()),
        target,
    }
}

/// Every id a counter carries, read from its key, registration id and owner id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Ids {
    /// The client that owns the counter (its client id).
    pub owner_id: Option<i64>,
    /// The registration id of the publication, subscription or image behind it.
    pub registration_id: Option<i64>,
    /// For a client heartbeat: the client's id.
    pub client_id: Option<i64>,
    /// Session id.
    pub session_id: Option<i32>,
    /// Stream id.
    pub stream_id: Option<i32>,
    /// Channel URI.
    pub channel: Option<String>,
    /// For a local socket address: the channel status counter it belongs to.
    pub channel_status_id: Option<i32>,
    /// For a local socket address: the bound address.
    pub local_address: Option<String>,
    /// Recording id.
    pub recording_id: Option<i64>,
    /// Archive id.
    pub archive_id: Option<i64>,
    /// Archive control session id.
    pub control_session_id: Option<i64>,
    /// Cluster id.
    pub cluster_id: Option<i32>,
    /// Clustered service id.
    pub service_id: Option<i32>,
    /// Cluster client session id.
    pub cluster_session_id: Option<i64>,
    /// For a cluster recovery state: each service's snapshot recording id.
    pub snapshot_recordings: Vec<i64>,
}

impl Ids {
    /// The ids present, as (name, value) pairs for display.
    #[must_use]
    pub fn pairs(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut add = |name: &str, value: Option<String>| {
            if let Some(v) = value {
                out.push((name.to_owned(), clean(&v)));
            }
        };
        add("owner id (client)", self.owner_id.map(|v| v.to_string()));
        add("client id", self.client_id.map(|v| v.to_string()));
        add(
            "registration id",
            self.registration_id.map(|v| v.to_string()),
        );
        add("stream id", self.stream_id.map(|v| v.to_string()));
        add("session id", self.session_id.map(|v| v.to_string()));
        add("channel", self.channel.clone());
        add(
            "channel status counter",
            self.channel_status_id.map(|v| v.to_string()),
        );
        add("local address", self.local_address.clone());
        add("recording id", self.recording_id.map(|v| v.to_string()));
        add("archive id", self.archive_id.map(|v| v.to_string()));
        add(
            "control session id",
            self.control_session_id.map(|v| v.to_string()),
        );
        add("cluster id", self.cluster_id.map(|v| v.to_string()));
        add("service id", self.service_id.map(|v| v.to_string()));
        add(
            "cluster session id",
            self.cluster_session_id.map(|v| v.to_string()),
        );
        if !self.snapshot_recordings.is_empty() {
            add(
                "snapshot recording ids",
                Some(
                    self.snapshot_recordings
                        .iter()
                        .map(i64::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
            );
        }
        out
    }
}

fn i64_at(key: &[u8], at: usize) -> Option<i64> {
    key.get(at..at.checked_add(8)?)
        .and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map(i64::from_le_bytes)
}

fn i32_at(key: &[u8], at: usize) -> Option<i32> {
    key.get(at..at.checked_add(4)?)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(i32::from_le_bytes)
}

/// The string of `length` bytes at `at`, `length` read from an `i32` at `at - 4`.
fn string_after_length(key: &[u8], length_at: usize) -> Option<String> {
    let length = usize::try_from(i32_at(key, length_at)?).ok()?;
    let from = length_at.checked_add(4)?;
    let bytes = key.get(from..from.checked_add(length)?)?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn layout_of(c: &Counter) -> KeyLayout {
    if c.type_id == 0 {
        KeyLayout::None
    } else {
        doc(c.type_id).map_or(KeyLayout::None, |d| d.key)
    }
}

/// The ids counter `c` of `s` carries.
pub(crate) fn ids_for(s: &Snapshot, c: &Counter) -> Ids {
    let detail = s.details.get(&c.id);
    let key: &[u8] = detail.map_or(&[], |d| d.key.as_slice());
    let mut ids = Ids {
        owner_id: owner_id(s, c),
        registration_id: detail.map(|d| d.registration_id).filter(|r| *r != 0),
        ..Ids::default()
    };
    match layout_of(c) {
        KeyLayout::Stream => {
            if let Some(k) = c.stream.clone().or_else(|| stream_key(key)) {
                ids.registration_id = Some(k.registration_id);
                ids.session_id = Some(k.session_id);
                ids.stream_id = Some(k.stream_id);
                ids.channel = Some(k.channel);
            }
        }
        KeyLayout::ChannelEndpoint => ids.channel = string_after_length(key, 0),
        KeyLayout::LocalSocket => {
            ids.channel_status_id = i32_at(key, 0);
            ids.local_address = string_after_length(key, 4).filter(|a| !a.is_empty());
        }
        KeyLayout::Heartbeat => ids.client_id = i64_at(key, 0),
        KeyLayout::Archive => ids.archive_id = i64_at(key, 0),
        KeyLayout::ArchiveControlSession => {
            ids.archive_id = i64_at(key, 0);
            ids.control_session_id = i64_at(key, 8);
        }
        KeyLayout::RecordingPos => recording_ids(c, key, &mut ids),
        KeyLayout::Cluster => ids.cluster_id = i32_at(key, 0),
        KeyLayout::ClusterService => {
            ids.cluster_id = i32_at(key, 0);
            ids.service_id = i32_at(key, 4);
        }
        KeyLayout::ClusterSession => {
            ids.cluster_id = i32_at(key, 0);
            ids.cluster_session_id = i64_at(key, 4);
        }
        KeyLayout::RecoveryState => {
            ids.cluster_id = i32_at(key, 24);
            let count = i32_at(key, 28)
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0);
            ids.snapshot_recordings = (0..count.min(key.len() / 8))
                .map_while(|i| i64_at(key, 32 + i * 8))
                .collect();
        }
        KeyLayout::None | KeyLayout::Unspecified => {}
    }
    ids
}

/// A recording position's ids: the key has the recording, session and
/// archive; the stream id and the channel are only in the label.
fn recording_ids(c: &Counter, key: &[u8], ids: &mut Ids) {
    let from_label = crate::archive::label_ids(&c.label);
    ids.recording_id = i64_at(key, 0).or_else(|| from_label.as_ref().map(|l| l.recording_id));
    ids.session_id = i32_at(key, 8).or_else(|| from_label.as_ref().map(|l| l.session_id));
    ids.stream_id = from_label.as_ref().map(|l| l.stream_id);
    ids.channel = from_label.as_ref().and_then(|l| l.channel.clone());
    let identity = i32_at(key, 12).and_then(|n| usize::try_from(n).ok());
    ids.archive_id = identity
        .and_then(|n| i64_at(key, 16usize.checked_add(n)?))
        .or_else(|| from_label.and_then(|l| l.archive_id));
}

/// The ids counter `id` of `s` carries; empty when `s` has no such counter.
#[must_use]
pub fn ids_of(s: &Snapshot, id: i32) -> Ids {
    s.counters
        .iter()
        .find(|c| c.id == id)
        .map(|c| ids_for(s, c))
        .unwrap_or_default()
}

fn short_name(c: &Counter) -> String {
    let found = if c.type_id == 0 {
        system_doc(c.id)
    } else {
        doc(c.type_id)
    };
    found.map_or_else(|| format!("type {}", c.type_id), |d| d.name.to_owned())
}

/// The stream counter `c` belongs to, as the Streams tab keys it: its ids
/// and the channel's identity (the transport and the endpoint), which tells
/// two streams with the same ids apart.
fn stream_of(s: &Snapshot, c: &Counter) -> Option<(i32, i32, bool, String)> {
    let ids = ids_for(s, c);
    let channel = ids.channel.as_deref()?;
    let bare = channel.strip_prefix(SPY_PREFIX).unwrap_or(channel);
    Some((
        ids.stream_id?,
        ids.session_id?,
        bare.starts_with(IPC_PREFIX),
        crate::streams::channel_identity(channel),
    ))
}

/// Everything counter `id` of `s` is related to.
///
/// In a fixed order: owner, what a client heartbeat owns, stream, channel
/// status, recording, archive, cluster, the stream's other counters and the
/// gaps between its positions. Empty when `s` has no such counter.
#[must_use]
pub fn related(s: &Snapshot, id: i32) -> Vec<Link> {
    let Some(c) = s.counters.iter().find(|c| c.id == id) else {
        return Vec::new();
    };
    let ids = ids_for(s, c);
    let mut out = Links::default();
    owner(s, c, &ids, &mut out);
    owned(s, c, &ids, &mut out);
    stream(s, c, &ids, &mut out);
    channel(s, c, &ids, &mut out);
    recording(s, c, &ids, &mut out);
    archive(s, c, &ids, &mut out);
    cluster(s, c, &ids, &mut out);
    siblings(s, c, &mut out);
    if out.cut {
        out.items.push(link(
            "links omitted",
            "counter explanation reached its link budget",
            None,
        ));
    }
    out.items
}

/// The client's name in a client heartbeat's label, if the client gave one.
///
/// The driver labels the counter `client-heartbeat: id=N`; the client then
/// appends ` name=NAME version=V commit=C` (Aeron's `ClientConductor` and
/// `aeron_client_conductor.c`), cut short at the label's maximum length.
#[must_use]
pub fn client_name(label: &str) -> Option<&str> {
    let (_, rest) = label.split_once(" name=")?;
    let name = rest.split_once(" version=").map_or(rest, |(name, _)| name);
    Some(name.trim()).filter(|n| !n.is_empty())
}

/// `client N`, with its name when its heartbeat's label carries one.
fn client_text(client: i64, beat: Option<&Counter>) -> String {
    beat.and_then(|b| client_name(&b.label)).map_or_else(
        || format!("client {client}"),
        |name| format!("client {client} ({name})"),
    )
}

/// The client's name, by client id, of every heartbeat whose label carries
/// one.
#[must_use]
pub fn client_names(s: &Snapshot) -> std::collections::HashMap<i64, String> {
    s.counters
        .iter()
        .filter(|b| b.type_id == HEARTBEAT)
        .filter_map(|b| Some((ids_for(s, b).client_id?, client_name(&b.label)?.to_owned())))
        .collect()
}

/// The client's Aeron version in its heartbeat's label, if it says one.
pub(crate) fn client_version(label: &str) -> Option<&str> {
    let (_, rest) = label.split_once(" version=")?;
    rest.split_whitespace().next()
}

/// Every client's heartbeat counter, by client id.
pub(crate) fn heartbeats(s: &Snapshot) -> std::collections::HashMap<i64, &Counter> {
    s.counters
        .iter()
        .filter(|b| b.type_id == HEARTBEAT)
        .filter_map(|b| Some((ids_for(s, b).client_id?, b)))
        .collect()
}

/// The client that owns counter `c` of `s`, by its client id.
#[must_use]
pub fn owner_id(s: &Snapshot, c: &Counter) -> Option<i64> {
    s.details.get(&c.id).map(|d| d.owner_id).filter(|o| *o >= 0)
}

fn owner(s: &Snapshot, c: &Counter, ids: &Ids, out: &mut Links) {
    let Some(client) = ids.owner_id else { return };
    let beat = s.counters.iter().find(|b| {
        b.type_id == HEARTBEAT && b.id != c.id && ids_for(s, b).client_id == Some(client)
    });
    let who = client_text(client, beat);
    out.push(beat.map_or_else(
        || {
            link(
                "owner",
                format!(
                    "client {client} no longer exists: its heartbeat counter is gone (it closed or timed out)"
                ),
                None,
            )
        },
        |b| {
            link(
                "owner",
                format!(
                    "{who}, last heartbeat {} ms before this read (counter {})",
                    s.taken_ms.saturating_sub(b.value).max(0),
                    b.id
                ),
                Some(Target::Counter(b.id)),
            )
        },
    ));
}

/// A heartbeat's client: the counters it owns.
fn owned(s: &Snapshot, beat: &Counter, ids: &Ids, out: &mut Links) {
    let Some(client) = ids.client_id else { return };
    let mine: Vec<&Counter> = s
        .counters
        .iter()
        .filter(|o| o.type_id != HEARTBEAT && ids_for(s, o).owner_id == Some(client))
        .collect();
    let by = client_name(&beat.label).map_or_else(String::new, |name| format!(" ({name})"));
    for o in mine.iter().take(OWNED_SHOWN) {
        out.push(link(
            "owns",
            format!("counter {} {} = {}{by}", o.id, short_name(o), o.value),
            Some(Target::Counter(o.id)),
        ));
    }
    if mine.len() > OWNED_SHOWN {
        out.push(link(
            "owns more",
            format!(
                "and {} more counters of {} (filter the Counters tab or use --type)",
                mine.len() - OWNED_SHOWN,
                client_text(client, Some(beat))
            ),
            None,
        ));
    }
}

fn stream(s: &Snapshot, c: &Counter, ids: &Ids, out: &mut Links) {
    let layout = layout_of(c);
    if matches!(layout, KeyLayout::Stream)
        && let Some((stream_id, session_id, ipc, channel)) = stream_of(s, c)
    {
        out.push(link(
            "stream",
            format!(
                "stream {stream_id} session {session_id} {} ({})",
                ids.channel.as_deref().unwrap_or(""),
                if ipc { "IPC" } else { "network" }
            ),
            Some(Target::Stream {
                stream_id,
                session_id,
                ipc,
                channel: Some(channel),
            }),
        ));
    }
}

/// A stream counter's channel status, and a channel status's streams and
/// bound address.
fn channel(s: &Snapshot, c: &Counter, ids: &Ids, out: &mut Links) {
    match layout_of(c) {
        KeyLayout::Stream => {
            let Some(reg) = ids.registration_id else {
                return;
            };
            let status = s.counters.iter().find(|o| {
                matches!(o.type_id, SEND_CHANNEL_STATUS | RECEIVE_CHANNEL_STATUS)
                    && ids_for(s, o).registration_id == Some(reg)
            });
            if let Some(o) = status {
                out.push(status_link(o));
            }
        }
        KeyLayout::ChannelEndpoint => {
            let Some(reg) = ids.registration_id else {
                return;
            };
            let mut seen: Vec<(i32, i32, bool, String)> = Vec::new();
            for o in &s.counters {
                if let Some(k) = stream_of(s, o)
                    && ids_for(s, o).registration_id == Some(reg)
                    && !seen.contains(&k)
                {
                    out.push(link(
                        "stream",
                        format!(
                            "stream {} session {} ({})",
                            k.0,
                            k.1,
                            if k.2 { "IPC" } else { "network" }
                        ),
                        Some(Target::Stream {
                            stream_id: k.0,
                            session_id: k.1,
                            ipc: k.2,
                            channel: Some(k.3.clone()),
                        }),
                    ));
                    seen.push(k);
                    if out.cut {
                        return;
                    }
                }
            }
            for o in &s.counters {
                if o.type_id == LOCAL_SOCKET_ADDRESS
                    && ids_for(s, o).channel_status_id == Some(c.id)
                    && let Some(a) = ids_for(s, o).local_address
                {
                    out.push(link("local address", a, Some(Target::Counter(o.id))));
                    if out.cut {
                        return;
                    }
                }
            }
        }
        KeyLayout::LocalSocket => {
            if let Some(status) = ids
                .channel_status_id
                .and_then(|n| s.counters.iter().find(|o| o.id == n))
            {
                out.push(status_link(status));
            }
        }
        _ => {}
    }
}

fn status_link(o: &Counter) -> Link {
    let state = explain(o).value_text.unwrap_or_default();
    link(
        "channel status",
        format!("{} counter {}: {state}", short_name(o), o.id),
        Some(Target::Counter(o.id)),
    )
}

/// A recording position's recording and recorded stream, and a stream
/// counter's recording.
fn recording(s: &Snapshot, c: &Counter, ids: &Ids, out: &mut Links) {
    if c.type_id == RECORDING_POSITION {
        let archive = ids
            .archive_id
            .map_or_else(String::new, |a| format!(" of archive {a}"));
        if let Some(r) = ids.recording_id {
            out.push(link(
                "recording",
                format!("recording {r}{archive}"),
                Some(Target::Recording(r)),
            ));
        }
        if let (Some(stream_id), Some(session_id)) = (ids.stream_id, ids.session_id) {
            // The stream this recording records: the one on the channel the
            // counter's label names. Two publications can share a session id
            // and a stream id on different channels.
            let lag = crate::archive::lags(s)
                .into_iter()
                .find(|l| l.counter_id == c.id);
            let behind = lag
                .as_ref()
                .and_then(|l| l.lag)
                .map_or_else(String::new, |n| format!(", {n} bytes behind its stream"));
            if let Some(channel) = lag.as_ref().and_then(|l| l.channel.as_deref()) {
                out.push(link(
                    "recorded stream",
                    format!("stream {stream_id} session {session_id} on {channel}{behind}"),
                    Some(Target::Stream {
                        stream_id,
                        session_id,
                        ipc: channel.starts_with(IPC_PREFIX),
                        channel: Some(crate::streams::channel_identity(channel)),
                    }),
                ));
            } else {
                let why = lag
                    .as_ref()
                    .and_then(|l| l.note.clone())
                    .unwrap_or_else(|| "it is not on this driver".to_owned());
                out.push(link(
                    "recorded stream",
                    format!("stream {stream_id} session {session_id}: {why}"),
                    None,
                ));
            }
        }
        return;
    }
    // A stream counter: which recordings record this stream.
    if layout_of(c) != KeyLayout::Stream {
        return;
    }
    let (Some(stream_id), Some(session_id)) = (ids.stream_id, ids.session_id) else {
        return;
    };
    let Some(channel) = ids.channel.as_deref() else {
        return;
    };
    for l in crate::archive::lags(s) {
        if l.stream_id == stream_id
            && l.session_id == session_id
            && l.channel
                .as_deref()
                .is_some_and(|ch| crate::streams::same_stream(ch, channel))
        {
            let lag = l
                .lag
                .map_or_else(String::new, |n| format!(", {n} bytes behind"));
            out.push(link(
                "recorded by",
                format!("recording {} at {}{lag}", l.recording_id, l.recorded),
                Some(Target::Counter(l.counter_id)),
            ));
            if out.cut {
                break;
            }
        }
    }
}

fn archive(s: &Snapshot, c: &Counter, ids: &Ids, out: &mut Links) {
    let Some(a) = ids.archive_id else { return };
    for o in &s.counters {
        if o.id != c.id && ids_for(s, o).archive_id == Some(a) {
            out.push(link(
                "archive",
                format!(
                    "{} counter {} = {} (archive {a})",
                    short_name(o),
                    o.id,
                    o.value
                ),
                Some(Target::Counter(o.id)),
            ));
            if out.cut {
                break;
            }
        }
    }
}

fn cluster(s: &Snapshot, c: &Counter, ids: &Ids, out: &mut Links) {
    let Some(cluster) = ids.cluster_id else {
        return;
    };
    let members: Vec<&Counter> = s
        .counters
        .iter()
        .filter(|o| ids_for(s, o).cluster_id == Some(cluster))
        .collect();
    let value = |type_id: i32| {
        members
            .iter()
            .find(|o| o.type_id == type_id)
            .map(|o| explain(o).value_text.unwrap_or_else(|| o.value.to_string()))
    };
    let parts: Vec<String> = [
        ("role", 201),
        ("election state", 207),
        ("module state", 200),
        ("commit position", 203),
        ("leadership term", 239),
    ]
    .into_iter()
    .filter_map(|(name, t)| value(t).map(|v| format!("{name} {v}")))
    .collect();
    if !parts.is_empty() {
        out.push(link(
            "cluster",
            format!("cluster {cluster}: {}", parts.join(", ")),
            None,
        ));
    }
    for o in members.iter().filter(|o| o.id != c.id) {
        out.push(link(
            "cluster counter",
            format!("{} counter {} = {}", short_name(o), o.id, o.value),
            Some(Target::Counter(o.id)),
        ));
        if out.cut {
            return;
        }
    }
    for (service, r) in ids
        .snapshot_recordings
        .iter()
        .enumerate()
        .filter(|(_, r)| **r >= 0)
    {
        out.push(link(
            "snapshot recording",
            format!("service {service} snapshot: recording {r}"),
            Some(Target::Recording(*r)),
        ));
        if out.cut {
            return;
        }
    }
}

/// A stream counter's siblings and the gaps between the stream's positions.
fn siblings(s: &Snapshot, c: &Counter, out: &mut Links) {
    if layout_of(c) != KeyLayout::Stream {
        return;
    }
    let Some(this) = stream_of(s, c) else { return };
    let same: Vec<&Counter> = s
        .counters
        .iter()
        .filter(|o| layout_of(o) == KeyLayout::Stream && stream_of(s, o).as_ref() == Some(&this))
        .collect();
    let beats = heartbeats(s);
    for o in same.iter().filter(|o| o.id != c.id) {
        let who = ids_for(s, o).owner_id.map_or_else(String::new, |n| {
            format!(", {}", client_text(n, beats.get(&n).copied()))
        });
        out.push(link(
            "sibling",
            format!("{} counter {} = {}{who}", short_name(o), o.id, o.value),
            Some(Target::Counter(o.id)),
        ));
        if out.cut {
            return;
        }
    }
    lags(&same, out);
}

/// The gaps between a stream's positions, the ones `StreamStat` and
/// `BacklogStat` show: only those whose two counters exist.
fn lags(same: &[&Counter], out: &mut Links) {
    let first = |t: i32| same.iter().find(|o| o.type_id == t);
    let gap = |label: &str,
               what: &str,
               from: Option<&&Counter>,
               minus: Option<&&Counter>,
               out: &mut Links| {
        if let (Some(a), Some(b)) = (from, minus) {
            out.push(link(
                "lag",
                format!(
                    "{label} = {} bytes {what} (counters {} and {})",
                    a.value.saturating_sub(b.value).max(0),
                    a.id,
                    b.id
                ),
                None,
            ));
        }
    };
    let (pub_pos, pub_lmt) = (first(PUBLISHER_POSITION), first(PUBLISHER_LIMIT));
    let (snd_pos, snd_lmt) = (first(SENDER_POSITION), first(SENDER_LIMIT));
    let (hwm, rcv_pos) = (first(RECEIVER_HWM), first(RECEIVER_POSITION));
    gap(
        "pub-lmt - pub-pos",
        "of headroom before back pressure",
        pub_lmt,
        pub_pos,
        out,
    );
    gap(
        "pub-pos - snd-pos",
        "the sender has still to send",
        pub_pos,
        snd_pos,
        out,
    );
    gap(
        "snd-lmt - snd-pos",
        "the sender may send now",
        snd_lmt,
        snd_pos,
        out,
    );
    gap(
        "rcv-hwm - rcv-pos",
        "missing below the high-water mark (loss not yet repaired)",
        hwm,
        rcv_pos,
        out,
    );
    // A spy and an IPC subscriber follow the publisher; any other
    // subscriber reads a network image and follows the receiver.
    let network = hwm.is_some() || rcv_pos.is_some() || snd_pos.is_some() || snd_lmt.is_some();
    for sub in same.iter().filter(|o| o.type_id == SUBSCRIBER_POSITION) {
        let spy = ids_channel_is_spy(sub);
        let (name, head) = if spy || !network {
            ("pub-pos", pub_pos)
        } else {
            ("rcv-hwm", hwm)
        };
        gap(
            &format!("{name} - sub-pos"),
            "behind its head",
            head,
            Some(sub),
            out,
        );
        if out.cut {
            break;
        }
    }
}

fn ids_channel_is_spy(c: &Counter) -> bool {
    c.stream
        .as_ref()
        .is_some_and(|k| k.channel.starts_with(SPY_PREFIX))
}
