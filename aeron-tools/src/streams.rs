//! The Streams tab: `StreamStat` and `BacklogStat` from the position
//! counters, plus the slow-consumer view (C3).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::snapshot::Snapshot;

/// What the Streams views do with Aeron Archive streams (`--archive-streams`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum ArchiveStreams {
    /// Among the others, in their usual place.
    #[default]
    Show,
    /// After all the others.
    Bottom,
    /// Identified healthy rows are left out, with a count.
    Hide,
}

/// A publisher with less than this share of its window left is lagging.
pub const LAG_HEADROOM_PCT: f64 = 50.0;

pub(crate) enum StreamWarning {
    Stopped,
    Lagging,
}

pub(crate) fn stream_warning(
    headroom: Option<f64>,
    publishes: bool,
    ipc: bool,
    alone: bool,
) -> Option<StreamWarning> {
    if (ipc && publishes && alone) || headroom.is_some_and(|h| h <= 0.0) {
        Some(StreamWarning::Stopped)
    } else if headroom.is_some_and(|h| h < LAG_HEADROOM_PCT) {
        Some(StreamWarning::Lagging)
    } else {
        None
    }
}

/// A passive Archive request channel and stream, written `STREAM_ID@CHANNEL`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArchiveControl {
    pub(crate) stream_id: i32,
    pub(crate) channel: String,
}

impl std::str::FromStr for ArchiveControl {
    type Err = &'static str;

    fn from_str(pair: &str) -> Result<Self, Self::Err> {
        let (stream, channel) = pair.split_once('@').ok_or("expected STREAM_ID@CHANNEL")?;
        Ok(Self {
            stream_id: stream
                .parse()
                .map_err(|_| "expected a signed 32-bit stream id")?,
            channel: archive_channel(channel)
                .ok_or("expected an IPC URI or a UDP URI with a nonzero endpoint")?,
        })
    }
}

/// Keep routing parameters for control matching. In particular, a dynamic
/// MDC or tagged channel cannot borrow evidence from a plain UDP endpoint.
pub(crate) fn archive_channel(uri: &str) -> Option<String> {
    if uri
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return None;
    }
    let (media, params) = uri.split_once('?').unwrap_or((uri, ""));
    if !matches!(media, IPC_PREFIX | "aeron:udp") {
        return None;
    }
    let mut keep = BTreeMap::new();
    for param in params.split('|').filter(|_| !params.is_empty()) {
        let (key, value) = param.split_once('=')?;
        if key.is_empty() || value.is_empty() || keep.insert(key, value).is_some() {
            return None;
        }
    }
    if media == "aeron:udp" {
        let (host, port) = keep.get("endpoint")?.rsplit_once(':')?;
        if host.is_empty() || port.parse::<u16>().ok()? == 0 {
            return None;
        }
    }
    for key in [
        "alias",
        "sparse",
        "term-length",
        "mtu",
        "init-term-id",
        "term-id",
        "term-offset",
    ] {
        keep.remove(key);
    }
    let mut channel = media.to_owned();
    for (i, (key, value)) in keep.into_iter().enumerate() {
        channel.push(if i == 0 { '?' } else { '|' });
        channel.push_str(key);
        channel.push('=');
        channel.push_str(value);
    }
    Some(channel)
}

/// A publisher's position and limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Publisher {
    /// Registration id.
    pub registration_id: i64,
    /// Publisher position (type 12).
    pub position: Option<i64>,
    /// Publisher limit (type 1): it cannot publish past this.
    pub limit: Option<i64>,
}

/// A network publication's sender.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Sender {
    /// Sender position (type 2).
    pub position: Option<i64>,
    /// Sender limit (type 9), set by flow control.
    pub limit: Option<i64>,
}

/// A network image's receiver.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Receiver {
    /// Receiver high-water mark (type 3).
    pub hwm: Option<i64>,
    /// Receiver position (type 5).
    pub position: Option<i64>,
}

/// One subscriber's position (type 4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Subscriber {
    /// Registration id of the subscription.
    pub registration_id: i64,
    /// Position.
    pub position: i64,
    /// A spy on this driver's network publication (`aeron-spy:` channel):
    /// it counts towards the publisher's limit as the sender does.
    pub spy: bool,
}

/// Spy subscriptions name the publication's channel with this prefix.
const SPY_PREFIX: &str = "aeron-spy:";

/// IPC channels start with this; every other stream is a network one.
pub(crate) const IPC_PREFIX: &str = "aeron:ipc";

/// The stream a channel names: its transport and the endpoint it reaches,
/// without the parameters that do not change which stream it is.
///
/// One stream can be written differently (`aeron:ipc` and
/// `aeron:ipc?term-length=65536`), so the parameters are dropped, except
/// the endpoint: two publications that share a session id and a stream id on
/// different endpoints are two streams.
pub(crate) fn channel_identity(channel: &str) -> String {
    let bare = channel.strip_prefix(SPY_PREFIX).unwrap_or(channel);
    let (transport, params) = bare.split_once('?').unwrap_or((bare, ""));
    let endpoint = params.split('|').find_map(|p| {
        let (key, value) = p.split_once('=')?;
        (key == "endpoint").then_some(value)
    });
    endpoint.map_or_else(
        || transport.to_owned(),
        |e| format!("{transport}?endpoint={e}"),
    )
}

/// Whether two channel texts name the same stream: the same text, or the
/// same stream written differently.
pub(crate) fn same_stream(a: &str, b: &str) -> bool {
    a == b || channel_identity(a) == channel_identity(b)
}

/// One stream: session, stream id and channel, as `BacklogStat` keys it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Stream {
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// Channel URI.
    pub channel: String,
    /// The publisher on this driver, if any.
    pub publisher: Option<Publisher>,
    /// The sender, for a network publication.
    pub sender: Option<Sender>,
    /// The receiver, for a network image.
    pub receiver: Option<Receiver>,
    /// Subscribers on this driver, by registration id.
    pub subscribers: Vec<Subscriber>,
    /// Bytes the sender still has to send: publisher position minus sender position.
    pub sender_backlog: Option<i64>,
    /// The subscriber furthest behind its head (C3): for IPC and spies the
    /// publisher position, for a network image the receiver's high-water
    /// mark. On IPC, and for a spy behind the sender, it holds the
    /// publisher's limit. `None` with no subscriber.
    pub slowest: Option<i64>,
    /// Bytes the slowest subscriber is behind its head.
    pub slowest_backlog: Option<i64>,
    /// How far the publisher is from back pressure, as a share of its window
    /// in percent: `(limit - position) / (limit - base)`, where the base is
    /// the lowest of the sender and any spy (network) or the lowest
    /// subscriber (IPC); 0 once the publisher has reached its limit.
    pub headroom_pct: Option<f64>,
}

impl Stream {
    /// How far `s` is behind its head: the publisher position for an IPC
    /// subscriber and a spy, the receiver's high-water mark for a network
    /// image's. A subscriber read ahead of its head is 0 behind, never
    /// negative.
    pub(crate) fn behind(&self, s: &Subscriber) -> Option<i64> {
        let head = if s.spy || (self.receiver.is_none() && self.sender.is_none()) {
            self.publisher.and_then(|p| p.position)
        } else {
            self.receiver.and_then(|r| r.hwm)
        };
        head.map(|h| h.saturating_sub(s.position).max(0))
    }
}

/// Group the position counters into streams, sorted by stream id and session id.
///
/// One stream per session, stream id and channel. Each counter carries the
/// URI of the publication or subscription that made it, which can be written
/// differently for one stream (`aeron:ipc` and
/// `aeron:ipc?term-length=65536`), so the URI text is not part of the key;
/// the transport and the endpoint are, because two publications can share a
/// session id and a stream id on different channels. The row shows the
/// publication's URI when there is one.
#[must_use]
pub fn streams(s: &Snapshot) -> Vec<Stream> {
    let mut by_key: BTreeMap<(i32, i32, bool, String), Stream> = BTreeMap::new();
    for c in &s.counters {
        let Some(k) = &c.stream else { continue };
        let spy = k.channel.starts_with(SPY_PREFIX);
        let channel = k.channel.strip_prefix(SPY_PREFIX).unwrap_or(&k.channel);
        let ipc = channel.starts_with(IPC_PREFIX);
        let stream = by_key
            .entry((k.stream_id, k.session_id, ipc, channel_identity(channel)))
            .or_insert_with(|| Stream {
                session_id: k.session_id,
                stream_id: k.stream_id,
                channel: channel.to_owned(),
                ..Stream::default()
            });
        let new = Publisher {
            registration_id: k.registration_id,
            ..Publisher::default()
        };
        if matches!(c.type_id, 1 | 2 | 9 | 12)
            && stream.publisher.is_none()
            && stream.sender.is_none()
        {
            channel.clone_into(&mut stream.channel);
        }
        match c.type_id {
            1 => stream.publisher.get_or_insert(new).limit = Some(c.value),
            12 => stream.publisher.get_or_insert(new).position = Some(c.value),
            2 => stream.sender.get_or_insert_default().position = Some(c.value),
            9 => stream.sender.get_or_insert_default().limit = Some(c.value),
            3 => stream.receiver.get_or_insert_default().hwm = Some(c.value),
            5 => stream.receiver.get_or_insert_default().position = Some(c.value),
            4 => stream.subscribers.push(Subscriber {
                registration_id: k.registration_id,
                position: c.value,
                spy,
            }),
            _ => {}
        }
    }
    by_key
        .into_values()
        .map(|mut st| {
            derive(&mut st);
            st
        })
        .collect()
}

fn derive(st: &mut Stream) {
    st.subscribers.sort_by_key(|s| s.registration_id);
    let pub_pos = st.publisher.and_then(|p| p.position);
    let pub_limit = st.publisher.and_then(|p| p.limit);
    let send_pos = st.sender.and_then(|s| s.position);
    // Saturating throughout: the positions come from a file we do not trust.
    st.sender_backlog = pub_pos.zip(send_pos).map(|(p, s)| p.saturating_sub(s));
    // Furthest behind its head; on a tie the lowest position, then the lowest
    // registration id (the subscribers are sorted by it, and `min_by_key`
    // keeps the first), so the same read always names the same subscriber.
    let slowest = st
        .subscribers
        .iter()
        .min_by_key(|s| (std::cmp::Reverse(st.behind(s)), s.position));
    st.slowest = slowest.map(|s| s.registration_id);
    st.slowest_backlog = slowest.and_then(|s| st.behind(s));
    let lowest = |spies_only: bool| {
        st.subscribers
            .iter()
            .filter(|s| !spies_only || s.spy)
            .map(|s| s.position)
            .min()
    };
    // Aeron: a network publication's limit follows the sender and its
    // spies (`aeron_network_publication.c`), an IPC one its subscribers.
    let base = if st.sender.is_some() {
        match (send_pos, lowest(true)) {
            (Some(s), Some(spy)) => Some(s.min(spy)),
            (s, spy) => s.or(spy),
        }
    } else {
        lowest(false)
    };
    st.headroom_pct = match (pub_pos, pub_limit, base) {
        (Some(pos), Some(limit), Some(base)) if limit > base => {
            #[allow(clippy::cast_precision_loss)] // a share for display
            let pct = limit.saturating_sub(pos) as f64 * 100.0 / limit.saturating_sub(base) as f64;
            // The offer that reaches the limit may end past it: still 0.
            Some(pct.max(0.0))
        }
        _ => None,
    };
}
