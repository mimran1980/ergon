//! What each Aeron counter is, what its value means and what support should
//! read from it: a catalogue of every counter id Aeron 1.54.4 defines
//! (`AeronCounters.java`), with no I/O.
//!
//! Every entry names the constant it comes from and says how far Aeron's own
//! source backs it ([`Class`]):
//!
//! - [`Class::Documented`]: the constant has a description in
//!   `AeronCounters.java` and the counter is allocated by code in the Aeron
//!   1.54.4 tree (its class, key layout and states are read from there).
//! - [`Class::Listed`]: the constant is in `AeronCounters.java`, but nothing
//!   else in the 1.54.4 Java or C sources uses it (a transport, a module or
//!   an application that is not in the tree allocates it), so the entry
//!   repeats the constant's one line and claims nothing about its values.
//! - [`Class::Unknown`]: any other id, from a newer Aeron or an application,
//!   shown as such by [`explain`].
//!
//! The advice (normal and worrying values, what to check next) restates what
//! Aeron's documented behaviour implies. Where Aeron says nothing the text is
//! [`NOT_STATED`].

use serde::Serialize;

use crate::snapshot::Counter;
use crate::tables::clean;

mod system;
mod types;

/// The Aeron release this catalogue was read from. A tool built against
/// another release must have the catalogue re-read first (a test compares it
/// with the built version).
pub const AERON_VERSION: &str = "1.54.4";

/// The text for a part of an entry that Aeron's source does not give.
pub const NOT_STATED: &str = "Aeron 1.54.4 does not say.";

/// How far Aeron's source backs an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Class {
    /// Described in `AeronCounters.java` and allocated by code in the tree.
    Documented,
    /// Only the constant is in `AeronCounters.java`; no code in the tree uses it.
    Listed,
    /// Not an id of this Aeron release.
    Unknown,
}

impl Class {
    /// The class as one word, for the output.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Documented => "documented",
            Self::Listed => "listed only",
            Self::Unknown => "unknown",
        }
    }
}

/// The part of Aeron that allocates a counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Area {
    /// The media driver: system counters, stream positions, channels, names.
    Driver,
    /// A kernel-bypass or encryption transport module (`EF_VI`, `VMA`, `ATS`, `DPDK`).
    Transport,
    /// The archive, and persistent subscriptions on it.
    Archive,
    /// A cluster's consensus module, service container, backup and standby.
    Cluster,
    /// Selector and sequencer counters.
    Application,
}

impl Area {
    /// The area as one word, for the output.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Driver => "driver",
            Self::Transport => "transport",
            Self::Archive => "archive",
            Self::Cluster => "cluster",
            Self::Application => "application",
        }
    }
}

/// What kind of value a counter holds; it gives the default advice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Kind {
    /// A byte position in a stream's log.
    Position,
    /// A position the producer may not pass.
    Limit,
    /// A running total of events or bytes.
    Total,
    /// A count of errors.
    Errors,
    /// A current number.
    Gauge,
    /// A maximum duration in nanoseconds.
    Max,
    /// How often a duration threshold was exceeded.
    Exceeded,
    /// A state stored as a code.
    State,
    /// A channel endpoint's status.
    Status,
    /// A time in milliseconds since the epoch.
    Timestamp,
    /// A value that is an identifier.
    Id,
    /// An indicator whose presence is the information.
    Indicator,
}

impl Kind {
    const fn meaning(self) -> &'static str {
        match self {
            Self::Position => {
                "A byte position in the stream's log: how far along the stream its owner has got. It only rises."
            }
            Self::Limit => {
                "A position the producer may not pass yet. Flow control moves it forward as consumers advance."
            }
            Self::Total => {
                "A running total since the counter was created; its rate matters more than its size."
            }
            Self::Errors => {
                "A count of errors the component has recorded; each one is also in the component's error log."
            }
            Self::Gauge => "A current number that goes up and down as things start and stop.",
            Self::Max => {
                "The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible."
            }
            Self::Exceeded => {
                "How many work cycles ran longer than the threshold configured for this agent."
            }
            Self::State => {
                "The current state, stored as a code. The decoded name is shown beside the value."
            }
            Self::Status => {
                "The status of a channel endpoint: 0 INITIALIZING, 1 ACTIVE, 2 CLOSING, -1 ERRORED."
            }
            Self::Timestamp => "A time, in milliseconds since the Unix epoch.",
            Self::Id => "The value is an identifier of the thing the label names.",
            Self::Indicator => "Its presence is the information; the value is not a measurement.",
        }
    }

    const fn normal(self) -> &'static str {
        match self {
            Self::Position => {
                "Rises while the stream carries data; the gaps to the stream's other positions stay small and steady."
            }
            Self::Limit => "Ahead of the position it limits, by up to the flow-control window.",
            Self::Total => "Flat, or rising in step with the traffic or work it counts.",
            Self::Errors => "0.",
            Self::Gauge => "What you expect to be running right now.",
            Self::Max => "Well below the threshold set for the matching 'exceeded' counter.",
            Self::Exceeded => "0, or flat.",
            Self::State => "The steady state of the component.",
            Self::Status => "ACTIVE.",
            Self::Timestamp => "Recent: close to the time of the read.",
            Self::Id => "Matches the entity you are looking into.",
            Self::Indicator => "Present while the thing it indicates exists.",
        }
    }

    const fn worrying(self) -> &'static str {
        match self {
            Self::Position => {
                "A position that stops rising while its neighbours still move, or a gap to the next position that keeps widening."
            }
            Self::Limit => {
                "Equal to the position it limits: no room is left and the producer sees back pressure."
            }
            Self::Total => "A rate that climbs, or stays above what the load explains.",
            Self::Errors => "Any rise since the last look.",
            Self::Gauge => "Zero when something should be running, or a number that only grows.",
            Self::Max => "At or above that threshold, or far above its usual size after a pause.",
            Self::Exceeded => "Rising: each increment is one stall longer than the threshold.",
            Self::State => {
                "A state that is not the steady one for long, or one that keeps changing."
            }
            Self::Status => {
                "ERRORED (the error log has the reason), or INITIALIZING that never ends."
            }
            Self::Timestamp => "Old: the thing it stamps has stopped updating it.",
            Self::Id => "An id that matches nothing else on the screen.",
            Self::Indicator => "Absent when the thing it indicates should exist.",
        }
    }

    const fn support(self) -> &'static str {
        match self {
            Self::Position => {
                "Read it with the stream's other positions (the related list shows them and the gaps): the gap that grows names the stage that is behind."
            }
            Self::Limit => {
                "Find the consumer holding it back: for IPC the slowest subscriber, for a network stream the receivers' status messages and the sender's position."
            }
            Self::Total => {
                "Mark the view (m) or run with --watch to see its rate over a known time before concluding anything."
            }
            Self::Errors => {
                "Read the error log of the component that owns the counter (the Errors tab shows the driver's), newest entry first."
            }
            Self::Gauge => {
                "Compare it with what is deployed; a number that only grows points at something that never closes."
            }
            Self::Max => {
                "The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often."
            }
            Self::Exceeded => {
                "Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall."
            }
            Self::State => {
                "Note the decoded state and when it changed; the component's error log and its other counters say why."
            }
            Self::Status => {
                "Read the Errors tab for the reason, then the channel URI (endpoint, interface) in the related stream."
            }
            Self::Timestamp => {
                "Compare it with the driver's heartbeat time on the Driver tab to see whether the clocks and the entity agree."
            }
            Self::Id => "Use it to find the entity in the other tabs; the related list links it.",
            Self::Indicator => {
                "Read its label and the related list; it carries no value of its own."
            }
        }
    }
}

/// How a counter's key is laid out, so the ids in it can be read.
///
/// Layouts are those of Aeron 1.54.4's allocating classes; offsets are in
/// bytes and integers little-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum KeyLayout {
    /// The counter has no key.
    None,
    /// The source does not say what the key holds.
    Unspecified,
    /// `StreamCounter`: registration id (i64), session id (i32), stream id
    /// (i32), channel length (i32) and channel.
    Stream,
    /// `ChannelEndpointStatus`: channel length (i32) and channel.
    ChannelEndpoint,
    /// `LocalSocketAddressStatus`: channel status counter id (i32), address
    /// length (i32) and address.
    LocalSocket,
    /// `HeartbeatTimestamp`: registration id of the client (i64).
    Heartbeat,
    /// `ArchiveCounters`: archive id (i64).
    Archive,
    /// `ControlSessionCounter`: archive id (i64), control session id (i64).
    ArchiveControlSession,
    /// `RecordingPos`: recording id (i64), session id (i32), source identity
    /// length (i32) and identity, archive id (i64).
    RecordingPos,
    /// `ClusterCounters`: cluster id (i32).
    Cluster,
    /// `ClusterCounters.allocateServiceCounter`: cluster id (i32), service id (i32).
    ClusterService,
    /// `ClusterSession`: cluster id (i32), cluster session id (i64).
    ClusterSession,
    /// `RecoveryState`: leadership term id (i64), log position (i64),
    /// timestamp (i64), cluster id (i32), service count (i32) and each
    /// service's snapshot recording id (i64).
    RecoveryState,
}

impl KeyLayout {
    /// One line saying what the key holds, for the reference.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::None => "no key",
            Self::Unspecified => "not stated in the source",
            Self::Stream => "registration id, session id, stream id, channel",
            Self::ChannelEndpoint => "channel",
            Self::LocalSocket => "channel status counter id, local socket address",
            Self::Heartbeat => "client registration id",
            Self::Archive => "archive id",
            Self::ArchiveControlSession => "archive id, control session id",
            Self::RecordingPos => "recording id, session id, source identity, archive id",
            Self::Cluster => "cluster id",
            Self::ClusterService => "cluster id, service id",
            Self::ClusterSession => "cluster id, cluster session id",
            Self::RecoveryState => {
                "leadership term id, log position, timestamp, cluster id, service snapshot recording ids"
            }
        }
    }
}

/// How the health line reads a counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watch {
    /// It should stay at zero: a value or a rise is reported.
    Flat,
    /// Its value is shown beside the verdict.
    Gauge,
}

/// One counter id's entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Doc {
    /// The type id, or for a system counter its id.
    pub id: i32,
    /// The constant's name in `AeronCounters.java`, without `_TYPE_ID` (or
    /// `SYSTEM_COUNTER_ID_`).
    pub constant: &'static str,
    /// A short name for the counter.
    pub name: &'static str,
    /// What allocates it.
    pub area: Area,
    /// What kind of value it holds.
    pub kind: Kind,
    /// How far Aeron's source backs the entry.
    pub class: Class,
    /// Its key layout.
    pub key: KeyLayout,
    /// What it counts or tracks, in Aeron's words where it has them.
    pub tracks: &'static str,
    meaning: &'static str,
    normal: &'static str,
    worrying: &'static str,
    support: &'static str,
    /// The states a state counter's value stands for, as (value, name).
    pub values: &'static [(i64, &'static str)],
    /// How the health line reads it; `None` when it does not.
    pub watch: Option<Watch>,
}

impl Doc {
    pub(crate) const fn new(
        id: i32,
        constant: &'static str,
        name: &'static str,
        area: Area,
        kind: Kind,
        key: KeyLayout,
        tracks: &'static str,
    ) -> Self {
        Self {
            id,
            constant,
            name,
            area,
            kind,
            class: Class::Documented,
            key,
            tracks,
            meaning: "",
            normal: "",
            worrying: "",
            support: "",
            values: &[],
            watch: None,
        }
    }

    pub(crate) const fn flat(self) -> Self {
        Self {
            watch: Some(Watch::Flat),
            ..self
        }
    }

    pub(crate) const fn gauge(self) -> Self {
        Self {
            watch: Some(Watch::Gauge),
            ..self
        }
    }

    pub(crate) const fn listed(self) -> Self {
        Self {
            class: Class::Listed,
            ..self
        }
    }

    pub(crate) const fn m(self, text: &'static str) -> Self {
        Self {
            meaning: text,
            ..self
        }
    }

    pub(crate) const fn n(self, text: &'static str) -> Self {
        Self {
            normal: text,
            ..self
        }
    }

    pub(crate) const fn w(self, text: &'static str) -> Self {
        Self {
            worrying: text,
            ..self
        }
    }

    pub(crate) const fn s(self, text: &'static str) -> Self {
        Self {
            support: text,
            ..self
        }
    }

    pub(crate) const fn v(self, values: &'static [(i64, &'static str)]) -> Self {
        Self { values, ..self }
    }

    /// What its value means.
    #[must_use]
    pub const fn meaning(&self) -> &'static str {
        match (self.class, self.meaning.is_empty()) {
            (Class::Listed, _) => LISTED_MEANING,
            (_, false) => self.meaning,
            (_, true) => self.kind.meaning(),
        }
    }

    /// What a healthy value looks like.
    #[must_use]
    pub const fn normal(&self) -> &'static str {
        match (self.class, self.normal.is_empty()) {
            (Class::Listed, _) => NOT_STATED,
            (_, false) => self.normal,
            (_, true) => self.kind.normal(),
        }
    }

    /// What a worrying value looks like.
    #[must_use]
    pub const fn worrying(&self) -> &'static str {
        match (self.class, self.worrying.is_empty()) {
            (Class::Listed, _) => NOT_STATED,
            (_, false) => self.worrying,
            (_, true) => self.kind.worrying(),
        }
    }

    /// What a person debugging a node should check next.
    #[must_use]
    pub const fn support(&self) -> &'static str {
        match (self.class, self.support.is_empty()) {
            (Class::Listed, _) => LISTED_SUPPORT,
            (_, false) => self.support,
            (_, true) => self.kind.support(),
        }
    }

    /// The name of the state `value` stands for, with the states of a system
    /// counter that holds a version decoded too; `None` for a counter whose
    /// value is not a code.
    #[must_use]
    pub fn value_text(&self, value: i64) -> Option<String> {
        // The system counter that holds the driver's version, composed as
        // major << 16 | minor << 8 | patch.
        if self.constant == "AERON_VERSION" {
            return Some(crate::health::semver(value));
        }
        if self.values.is_empty() {
            return None;
        }
        Some(self.values.iter().find(|(v, _)| *v == value).map_or_else(
            || format!("not a state this Aeron defines: {value}"),
            |(_, name)| (*name).to_owned(),
        ))
    }
}

const LISTED_MEANING: &str = "Aeron 1.54.4 lists this id in AeronCounters.java with the line above and defines nothing else about it in its source: the code that allocates it is not in the tree.";
const LISTED_SUPPORT: &str = "Read the counter's label for what it counts, and the documentation of the module that allocates it (a transport, the cluster standby or an application).";

/// The system counters (type id 0), indexed by id.
#[must_use]
pub fn system_docs() -> &'static [Doc] {
    &system::DOCS
}

/// The entry of system counter `id`, if Aeron 1.54.4 defines it.
#[must_use]
pub fn system_doc(id: i32) -> Option<&'static Doc> {
    usize::try_from(id).ok().and_then(|i| system::DOCS.get(i))
}

/// Every counter type id's entry, in id order.
#[must_use]
pub fn type_docs() -> &'static [Doc] {
    &types::DOCS
}

/// The entry of counter type id `type_id`, if Aeron 1.54.4 defines it.
#[must_use]
pub fn doc(type_id: i32) -> Option<&'static Doc> {
    types::DOCS
        .binary_search_by_key(&type_id, |d| d.id)
        .ok()
        .and_then(|i| types::DOCS.get(i))
}

/// A counter explained: the catalogue's text, or an honest statement that
/// Aeron 1.54.4 does not define it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Explanation {
    /// The counter's short name.
    pub name: String,
    /// How far Aeron's source backs this.
    pub class: Class,
    /// What it counts or tracks.
    pub description: String,
    /// What its value means.
    pub meaning: String,
    /// What a healthy value looks like.
    pub normal: String,
    /// What a worrying value looks like.
    pub worrying: String,
    /// What to check next.
    pub support: String,
    /// Its current value decoded, for state, status and version counters.
    pub value_text: Option<String>,
    /// Where in Aeron's source the entry comes from.
    pub source: String,
    /// What its key holds.
    pub key: String,
    /// The catalogue entry, when there is one.
    #[serde(skip)]
    pub doc: Option<&'static Doc>,
}

/// Explain `c`: a system counter by its id, any other by its type id.
///
/// An id Aeron 1.54.4 does not define gets an entry that says so, with the
/// type id and label, and never fails.
#[must_use]
pub fn explain(c: &Counter) -> Explanation {
    let found = if c.type_id == 0 {
        system_doc(c.id)
    } else {
        doc(c.type_id)
    };
    found.map_or_else(
        || unknown(c),
        |d| {
            let constant = if c.type_id == 0 {
                format!("SYSTEM_COUNTER_ID_{}", d.constant)
            } else {
                format!("{}_TYPE_ID", d.constant)
            };
            Explanation {
                name: d.name.to_owned(),
                class: d.class,
                description: d.tracks.to_owned(),
                meaning: d.meaning().to_owned(),
                normal: d.normal().to_owned(),
                worrying: d.worrying().to_owned(),
                support: d.support().to_owned(),
                value_text: d.value_text(c.value),
                source: format!("Aeron {AERON_VERSION} AeronCounters.{constant}"),
                key: d.key.describe().to_owned(),
                doc: Some(d),
            }
        },
    )
}

fn unknown(c: &Counter) -> Explanation {
    let label = clean(&c.label);
    let what = if c.type_id == 0 {
        format!("system counter id {}", c.id)
    } else {
        format!("type id {}", c.type_id)
    };
    let custom = c.type_id >= 1000;
    Explanation {
        name: if c.type_id == 0 {
            format!("system {}", c.id)
        } else {
            format!("type {}", c.type_id)
        },
        class: Class::Unknown,
        description: format!("not documented for this Aeron version: {what}, label \"{label}\""),
        meaning: if custom {
            "Aeron reserves type ids below 1000 for itself, so this is a counter an application or a module added; its owner documents it.".to_owned()
        } else {
            format!("Aeron {AERON_VERSION} defines no counter with this id: it may come from a newer Aeron or from a module Aeron does not ship.")
        },
        normal: NOT_STATED.to_owned(),
        worrying: NOT_STATED.to_owned(),
        support: "Read the label, and the documentation of whatever allocates it; if this tool is older than the driver, update the tool.".to_owned(),
        value_text: None,
        source: "not in the catalogue".to_owned(),
        key: KeyLayout::Unspecified.describe().to_owned(),
        doc: None,
    }
}
