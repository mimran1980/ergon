//! Every counter type id of `AeronCounters.java` (Aeron 1.54.4), in id order.
//! `tracks` is the constant's description there. Entries marked `lst` are
//! listed in `AeronCounters.java` and used nowhere else in the 1.54.4 Java or C
//! sources, so they carry no claim about their values.

use super::{Area, Doc, KeyLayout, Kind};

const fn drv(
    id: i32,
    constant: &'static str,
    name: &'static str,
    kind: Kind,
    key: KeyLayout,
    tracks: &'static str,
) -> Doc {
    Doc::new(id, constant, name, Area::Driver, kind, key, tracks)
}

const fn arc(
    id: i32,
    constant: &'static str,
    name: &'static str,
    kind: Kind,
    key: KeyLayout,
    tracks: &'static str,
) -> Doc {
    Doc::new(id, constant, name, Area::Archive, kind, key, tracks)
}

const fn clu(
    id: i32,
    constant: &'static str,
    name: &'static str,
    kind: Kind,
    key: KeyLayout,
    tracks: &'static str,
) -> Doc {
    Doc::new(id, constant, name, Area::Cluster, kind, key, tracks)
}

/// A constant that is listed and used nowhere else in the tree.
const fn lst(id: i32, constant: &'static str, area: Area, tracks: &'static str) -> Doc {
    Doc::new(
        id,
        constant,
        constant,
        area,
        Kind::Indicator,
        KeyLayout::Unspecified,
        tracks,
    )
    .listed()
}

const NAME_ONLY: &str = "AeronCounters.java gives only the constant's name, no description.";

const CHANNEL_STATUS: &[(i64, &str)] = &[
    (0, "INITIALIZING"),
    (1, "ACTIVE"),
    (2, "CLOSING"),
    (-1, "ERRORED"),
];

const CONSENSUS_STATE: &[(i64, &str)] = &[
    (0, "INIT"),
    (1, "ACTIVE"),
    (2, "SUSPENDED"),
    (3, "SNAPSHOT"),
    (4, "QUITTING"),
    (5, "TERMINATING"),
    (6, "CLOSED"),
];

const ROLE: &[(i64, &str)] = &[(0, "FOLLOWER"), (1, "CANDIDATE"), (2, "LEADER")];

const ELECTION_STATE: &[(i64, &str)] = &[
    (0, "INIT"),
    (1, "CANVASS"),
    (2, "NOMINATE"),
    (3, "CANDIDATE_BALLOT"),
    (4, "FOLLOWER_BALLOT"),
    (5, "LEADER_LOG_REPLICATION"),
    (6, "LEADER_REPLAY"),
    (7, "LEADER_INIT"),
    (8, "LEADER_READY"),
    (9, "FOLLOWER_LOG_REPLICATION"),
    (10, "FOLLOWER_REPLAY"),
    (11, "FOLLOWER_CATCHUP_INIT"),
    (12, "FOLLOWER_CATCHUP_AWAIT"),
    (13, "FOLLOWER_CATCHUP"),
    (14, "FOLLOWER_LOG_INIT"),
    (15, "FOLLOWER_LOG_AWAIT"),
    (16, "FOLLOWER_READY"),
    (17, "CLOSED"),
];

const CONTROL_TOGGLE: &[(i64, &str)] = &[
    (0, "INACTIVE"),
    (1, "NEUTRAL"),
    (2, "SUSPEND"),
    (3, "RESUME"),
    (4, "SNAPSHOT"),
    (5, "SHUTDOWN"),
    (6, "ABORT"),
    (7, "STANDBY_SNAPSHOT"),
];

const NODE_TOGGLE: &[(i64, &str)] = &[
    (0, "INACTIVE"),
    (1, "NEUTRAL"),
    (2, "REPLICATE_STANDBY_SNAPSHOT"),
    (3, "VALIDATE_RECORDING_LOG"),
];

const BACKUP_STATE: &[(i64, &str)] = &[
    (0, "BACKUP_QUERY"),
    (1, "SNAPSHOT_RETRIEVE"),
    (2, "LIVE_LOG_RECORD"),
    (3, "LIVE_LOG_REPLAY"),
    (4, "UPDATE_RECORDING_LOG"),
    (5, "BACKING_UP"),
    (6, "RESET_BACKUP"),
    (7, "CLOSED"),
];

const PERSISTENT_SUBSCRIPTION_STATE: &[(i64, &str)] = &[
    (0, "AWAIT_ARCHIVE_CONNECTION"),
    (1, "SEND_LIST_RECORDING_REQUEST"),
    (2, "AWAIT_LIST_RECORDING_RESPONSE"),
    (3, "SEND_REPLAY_REQUEST"),
    (4, "AWAIT_REPLAY_RESPONSE"),
    (5, "ADD_REPLAY_SUBSCRIPTION"),
    (6, "AWAIT_REPLAY_SUBSCRIPTION"),
    (7, "AWAIT_REPLAY_CHANNEL_ENDPOINT"),
    (8, "ADD_REQUEST_PUBLICATION"),
    (9, "AWAIT_REQUEST_PUBLICATION"),
    (10, "SEND_REPLAY_TOKEN_REQUEST"),
    (11, "AWAIT_REPLAY_TOKEN"),
    (12, "REPLAY"),
    (13, "ATTEMPT_SWITCH"),
    (14, "ADD_LIVE_SUBSCRIPTION"),
    (15, "AWAIT_LIVE"),
    (16, "LIVE"),
    (17, "FAILED"),
];

use KeyLayout as K;

/// One entry per type id, sorted by id.
pub(super) static DOCS: [Doc; 189] = [
    // ---- media driver: 0 to 21 ----
    drv(0, "DRIVER_SYSTEM_COUNTER", "system counter", Kind::Total, K::None, "System-wide counters for monitoring. These are separate from counters used for position tracking on streams.")
        .m("Type id 0 marks the driver's system counters; each is explained by its own id (bytes sent, NAKs, errors, cycle times, ...)."),
    drv(1, "DRIVER_PUBLISHER_LIMIT", "pub-lmt", Kind::Limit, K::Stream, "The limit as a position in bytes applied to publishers on a session-channel-stream tuple. Publishers will experience back pressure when this position is passed as a means of flow control."),
    drv(2, "DRIVER_SENDER_POSITION", "snd-pos", Kind::Position, K::Stream, "The position the Sender has reached for sending data to the media on a session-channel-stream tuple.")
        .w("Flat while pub-pos advances: the sender is not sending (a stalled sender agent or a closed snd-lmt). A gap pub-pos minus snd-pos is the sender backlog.")
        .s("Read pub-pos, snd-pos and snd-lmt together: if snd-pos has reached snd-lmt flow control is holding the sender; if not, check the sender's cycle time."),
    drv(3, "DRIVER_RECEIVER_HWM", "rcv-hwm", Kind::Position, K::Stream, "The highest position the Receiver has observed on a session-channel-stream tuple while rebuilding the stream. It is possible the stream is not complete to this point if the stream has experienced loss.")
        .n("Equal to rcv-pos, or just ahead of it while packets are in flight.")
        .w("Well ahead of rcv-pos: the receiver has seen data past a gap and is waiting for the missing part (loss).")
        .s("Open the Loss tab for this stream and source; read 'NAKs sent' and the sender's 'Retransmits sent'; check the network path and the socket receive buffer."),
    drv(4, "DRIVER_SUBSCRIBER_POSITION", "sub-pos", Kind::Position, K::Stream, "The position an individual Subscriber has reached on a session-channel-stream tuple. It is possible to have multiple Subscribers on the same machine tracked by a MediaDriver.")
        .m("How far one subscriber has consumed the stream; each subscription has its own counter.")
        .w("Far behind pub-pos (IPC) or rcv-hwm (network): a slow consumer that holds the stream's limit back.")
        .s("The related list gives the lag to the stream's head (pub-pos for IPC, rcv-hwm for a network image) and names the slowest subscriber; find that client by its owner id and check what it is doing (slow handler, paused thread, full downstream)."),
    drv(5, "DRIVER_RECEIVER_POS", "rcv-pos", Kind::Position, K::Stream, "The highest position the Receiver has rebuilt up to on a session-channel-stream tuple while rebuilding the stream. The stream is complete up to this point.")
        .w("Stuck below rcv-hwm: a gap is not being repaired.")
        .s("Open the Loss tab and check NAKs and retransmits; a gap that is never filled can end in an image timing out."),
    drv(6, "DRIVER_SEND_CHANNEL_STATUS", "snd-channel", Kind::Status, K::ChannelEndpoint, "The status of a send-channel-endpoint represented as a counter value.")
        .v(CHANNEL_STATUS),
    drv(7, "DRIVER_RECEIVE_CHANNEL_STATUS", "rcv-channel", Kind::Status, K::ChannelEndpoint, "The status of a receive-channel-endpoint represented as a counter value.")
        .v(CHANNEL_STATUS),
    drv(9, "DRIVER_SENDER_LIMIT", "snd-lmt", Kind::Limit, K::Stream, "The position the Sender can immediately send up-to on a session-channel-stream tuple.")
        .m("How far the sender may send now; flow control sets it from the receivers' status messages.")
        .n("Ahead of snd-pos by up to the receiver window.")
        .w("Equal to snd-pos: the sender is held by flow control and publishers will see back pressure.")
        .s("Check the receivers: their status messages and sub-pos; read 'Sender flow control limits' and 'snd-bpe' for how often it happens."),
    drv(10, "DRIVER_PER_IMAGE", "per-image indicator", Kind::Indicator, K::Stream, "A counter per Image indicating presence of the congestion control.")
        .m("One exists per image while the image's congestion control exists; its value is not a measurement.")
        .s("Use its key to see which image (registration id, session, stream, channel) exists on this host."),
    drv(11, "DRIVER_HEARTBEAT", "client-heartbeat", Kind::Timestamp, K::Heartbeat, "A counter for tracking the last heartbeat of an entity with a given registration id.")
        .m("For a client: the time of its last heartbeat to the driver, in milliseconds since the epoch. The key is the client's id, which other counters carry as their owner id.")
        .n("Within a fraction of the client liveness timeout of the time of the read.")
        .w("An age that approaches the client liveness timeout (shown on the Driver tab): past it the driver drops the client and what it owns.")
        .s("Use the client id to list the counters it owns (the related list); if the heartbeat is old, check the client process (hung, paused or starved of CPU)."),
    drv(12, "DRIVER_PUBLISHER_POS", "pub-pos", Kind::Position, K::Stream, "The position in bytes a publication has reached appending to the log. Not a real-time value like the others: the conductor updates it for monitoring.")
        .w("Flat while the application says it is publishing, or a limit (pub-lmt) it has caught up with: the publisher is back-pressured.")
        .s("Read pub-pos against pub-lmt for headroom and against the sub-pos or snd-pos below it for backlog (the related list computes both)."),
    drv(13, "DRIVER_SENDER_BPE", "snd-bpe", Kind::Total, K::Stream, "Count of back-pressure events (BPE)s a sender has experienced on a stream.")
        .n("0, or flat on a stream whose receivers keep up.")
        .w("A rise: the receivers of this stream do not keep up with the sender.")
        .s("See the stream's rcv and sub positions on the receiving host; read the system counter 'sender flow control limits' for the driver-wide count."),
    drv(14, "DRIVER_LOCAL_SOCKET_ADDRESS_STATUS", "local socket address", Kind::Status, K::LocalSocket, "The status of a bind address and port for the local end of a channel. When the value is ACTIVE the key and label hold the socket address and port that is bound.")
        .v(CHANNEL_STATUS),
    drv(15, "NAME_RESOLVER_NEIGHBORS_COUNTER", "resolver neighbors", Kind::Gauge, K::Unspecified, "Count of media driver neighbors for name resolution."),
    drv(16, "NAME_RESOLVER_CACHE_ENTRIES_COUNTER", "resolver cache entries", Kind::Gauge, K::Unspecified, "Count of entries in the name resolver cache."),
    drv(17, "FLOW_CONTROL_RECEIVERS_COUNTER", "fc-receivers", Kind::Gauge, K::Stream, "Count of number of active receivers for flow control strategy.")
        .n("The number of receivers you expect for the stream.")
        .w("Fewer than expected: a receiver was dropped or never joined; more than expected: an unknown receiver is attached.")
        .s("Compare with the receivers deployed; a missing receiver may have timed out (see 'status messages' and image liveness)."),
    drv(18, "MDC_DESTINATIONS_COUNTER", "mdc-num-dest", Kind::Gauge, K::ChannelEndpoint, "Count of number of destinations for multi-destination cast channels.")
        .n("The number of destinations you configured or added.")
        .s("Compare with the destinations you expect; a lower number means a destination was removed or never resolved."),
    drv(19, "DRIVER_SENDER_NAKS_RECEIVED", "snd-naks-received", Kind::Total, K::Stream, "The number of NAK messages received by the Sender.")
        .n("0 or very low.")
        .w("A steady rise: receivers of this stream are missing data.")
        .s("Check the receivers' rcv-hwm against rcv-pos, the system counter 'retransmits sent', and the network path."),
    drv(20, "DRIVER_RECEIVER_NAKS_SENT", "rcv-naks-sent", Kind::Total, K::Stream, "The number of NAK messages sent by the Receiver.")
        .n("0 or very low.")
        .w("A steady rise: this stream is losing packets on the way in.")
        .s("Open the Loss tab for the stream and source; check the NIC, switch and socket receive buffer."),
    drv(21, "NAME_RESOLVER_BOOTSTRAP_NEIGHBOR_COUNTER", "resolver bootstrap neighbor", Kind::Indicator, K::Unspecified, "Counter for each bootstrap neighbors used for driver name resolution."),
    // ---- listed only: transports 50 to 95 ----
    lst(50, "EF_VI_PORT_INFO", Area::Transport, NAME_ONLY),
    lst(51, "EF_VI_TRANSPORT", Area::Transport, NAME_ONLY),
    lst(52, "EF_VI_TX_NOBUFS", Area::Transport, NAME_ONLY),
    lst(53, "EF_VI_TX_EAGAIN", Area::Transport, NAME_ONLY),
    lst(54, "EF_VI_TX_ERROR", Area::Transport, NAME_ONLY),
    lst(55, "EF_VI_RX_DISCARD", Area::Transport, NAME_ONLY),
    lst(56, "EF_VI_RX_INVALID", Area::Transport, NAME_ONLY),
    lst(57, "EF_VI_RX_PKTS", Area::Transport, NAME_ONLY),
    lst(58, "EF_VI_RX_BYTES", Area::Transport, NAME_ONLY),
    lst(59, "EF_VI_TX_PKTS", Area::Transport, NAME_ONLY),
    lst(60, "EF_VI_TX_BYTES", Area::Transport, NAME_ONLY),
    lst(61, "VMA_TRANSPORTS", Area::Transport, NAME_ONLY),
    lst(62, "VMA_RX_ZERO_COPY_BYTES", Area::Transport, NAME_ONLY),
    lst(63, "VMA_RX_DATA_COPY_BYTES", Area::Transport, NAME_ONLY),
    lst(65, "ATS_TRANSPORTS", Area::Transport, NAME_ONLY),
    lst(66, "ATS_DISCARDS_NON_ATS", Area::Transport, NAME_ONLY),
    lst(67, "ATS_BYTES_ENCRYPTED", Area::Transport, NAME_ONLY),
    lst(68, "ATS_BYTES_DECRYPTED", Area::Transport, NAME_ONLY),
    lst(69, "ATS_AEAD_ERRORS", Area::Transport, NAME_ONLY),
    lst(70, "ATS_RSA_KEY_UNKNOWN", Area::Transport, NAME_ONLY),
    lst(71, "ATS_EC_KEY_SIG_ERRORS", Area::Transport, NAME_ONLY),
    lst(72, "ATS_UNICAST_RE_KEYINGS", Area::Transport, NAME_ONLY),
    lst(73, "ATS_UNICAST_RE_KEYING_RSA_KEY_MISMATCH", Area::Transport, NAME_ONLY),
    lst(74, "ATS_DROPPED_SM", Area::Transport, NAME_ONLY),
    lst(75, "DPDK_PORT_INFO", Area::Transport, NAME_ONLY),
    lst(76, "DPDK_TRANSPORT", Area::Transport, NAME_ONLY),
    lst(77, "DPDK_NOBUFS", Area::Transport, NAME_ONLY),
    lst(78, "DPDK_TX_EAGAIN", Area::Transport, NAME_ONLY),
    lst(79, "DPDK_ERROR", Area::Transport, NAME_ONLY),
    lst(82, "DPDK_PKTS", Area::Transport, NAME_ONLY),
    lst(83, "DPDK_BYTES", Area::Transport, NAME_ONLY),
    lst(84, "DPDK_MISSED_PACKETS", Area::Transport, NAME_ONLY),
    lst(85, "DPDK_ARP_MISS", Area::Transport, NAME_ONLY),
    lst(86, "DPDK_RX_SENDER_DISCARD", Area::Transport, NAME_ONLY),
    lst(87, "DPDK_POLLER", Area::Transport, NAME_ONLY),
    lst(88, "DPDK_QUEUE_DROP_COUNT", Area::Transport, NAME_ONLY),
    lst(89, "DPDK_CHECKSUM_FAILURE", Area::Transport, NAME_ONLY),
    lst(90, "DPDK_FRAGMENTED_PACKETS", Area::Transport, NAME_ONLY),
    lst(91, "DPDK_MEMPOOL_AVAILABLE", Area::Transport, NAME_ONLY),
    lst(92, "DPDK_EXTENDED_STATS", Area::Transport, NAME_ONLY),
    lst(93, "DPDK_RX_UNSUPPORTED_ETHERNET_TYPE", Area::Transport, NAME_ONLY),
    lst(94, "DPDK_RX_UNSUPPORTED_PROTOCOL", Area::Transport, NAME_ONLY),
    lst(95, "DPDK_RX_RECEIVER_DISCARD", Area::Transport, NAME_ONLY),
    // ---- archive: 100 to 117 ----
    arc(100, "ARCHIVE_RECORDING_POSITION", "rec-pos", Kind::Position, K::RecordingPos, "The position a recording has reached when being archived.")
        .m("How many bytes of the stream the archive has recorded into the recording. The key holds the recording id, the session id of the recorded stream and the archive id.")
        .n("Close behind the recorded stream's position and rising with it.")
        .w("Flat while the stream advances, or a lag to the stream that keeps growing: the recorder is not keeping up or has stopped.")
        .s("The related list gives the recorded stream, the recording and the lag; then check the archive's recorder max write time, its error count and the free space on the archive volume (Archive dir tab)."),
    arc(101, "ARCHIVE_ERROR_COUNT", "archive errors", Kind::Errors, K::Archive, "The type id of the counter used for keeping track of the number of errors that have occurred.")
        .flat()
        .s("The archive logs its errors in its own error log (mark file), not the driver's: read it with the archive's tooling, newest first; the key's archive id says which archive."),
    arc(102, "ARCHIVE_CONTROL_SESSIONS", "archive control sessions", Kind::Gauge, K::Archive, "The count of concurrent control sessions.")
        .n("The number of archive clients you expect to be connected.")
        .s("List the clients with the 'control-session' counters of the same archive id."),
    arc(103, "ARCHIVE_MAX_CYCLE_TIME", "archive max cycle time", Kind::Max, K::Archive, "The max duty cycle time of an archive agent.")
        .gauge()
        .n("Far below the archive's cycle threshold."),
    arc(104, "ARCHIVE_CYCLE_TIME_THRESHOLD_EXCEEDED", "archive cycle threshold exceeded", Kind::Exceeded, K::Archive, "The count of cycle time threshold exceeded of an archive agent.").flat(),
    arc(105, "ARCHIVE_RECORDER_MAX_WRITE_TIME", "recorder max write time", Kind::Max, K::Archive, "The max time it took the recorder to write a block of data to the storage.")
        .gauge()
        .m("The longest a single write of a block of data to the archive's storage took.")
        .n("Small and steady for the storage in use.")
        .w("A spike: the storage was slow or stalled, so recording can fall behind (rec-pos lag).")
        .s("Check the archive volume's latency and free space (Archive dir tab) and the rec-pos lag."),
    arc(106, "ARCHIVE_RECORDER_TOTAL_WRITE_BYTES", "recorder total write bytes", Kind::Total, K::Archive, "The total number of bytes written by the recorder to the storage.")
        .s("Use its per-second change as the recording write rate; compare with the volume's capacity and time until full on the Archive dir tab."),
    arc(107, "ARCHIVE_RECORDER_TOTAL_WRITE_TIME", "recorder total write time", Kind::Total, K::Archive, "The total time the recorder spent writing data to the storage.")
        .s("Divide its change by the change of 'recorder total write bytes' for the time per byte; a rise means the storage is slowing."),
    arc(108, "ARCHIVE_REPLAYER_MAX_READ_TIME", "replayer max read time", Kind::Max, K::Archive, "The max time it took the replayer to read a block from the storage.")
        .m("The longest a single read of a block of data from the archive's storage took.")
        .n("Small and steady for the storage in use.")
        .w("A spike: the storage was slow or stalled, so replays can lag.")
        .s("Check the archive volume's latency; compare with the number of replay sessions."),
    arc(109, "ARCHIVE_REPLAYER_TOTAL_READ_BYTES", "replayer total read bytes", Kind::Total, K::Archive, "The total number of bytes read by the replayer from the storage."),
    arc(110, "ARCHIVE_REPLAYER_TOTAL_READ_TIME", "replayer total read time", Kind::Total, K::Archive, "The total time the replayer spent reading data from the storage."),
    arc(111, "ARCHIVE_RECORDING_SESSION_COUNT", "recording sessions", Kind::Gauge, K::Archive, "The count of active recording sessions.")
        .n("The number of streams you expect the archive to be recording.")
        .w("Fewer than expected: a recording stopped; check the rec-pos counters.")
        .s("Compare with the rec-pos counters of the same archive id and the Recordings tab."),
    arc(112, "ARCHIVE_REPLAY_SESSION_COUNT", "replay sessions", Kind::Gauge, K::Archive, "The count of active replay sessions.")
        .n("The number of replays you expect to be running.")
        .s("Compare with the replays your clients should have open."),
    arc(113, "ARCHIVE_CONTROL_SESSION", "control-session", Kind::Id, K::ArchiveControlSession, "Tracking Archive clients: the value is the control session id, the label holds the client's details (since 1.49.0).")
        .m("One per client connected to the archive; the value is its control session id and the key holds the archive id and the same control session id.")
        .n("One per connected archive client.")
        .w("One for a client that has gone away, or none for a client that should be connected.")
        .s("Match the label's client details to the process; the archive's control sessions counter gives the total."),
    arc(114, "PERSISTENT_SUBSCRIPTION_STATE", "persistent subscription state", Kind::State, K::None, "The state of a PersistentSubscription; the label holds the replay and live stream ids and channels.")
        .v(PERSISTENT_SUBSCRIPTION_STATE)
        .n("LIVE once it has caught up with the live stream; REPLAY while it catches up.")
        .w("FAILED, or a state that is not LIVE or REPLAY for long (an AWAIT state that does not move).")
        .s("A persistent subscription replays from an archive and then joins the live stream: check that the archive is reachable (control sessions), the recording exists, and the channels in the label."),
    arc(115, "PERSISTENT_SUBSCRIPTION_JOIN_DIFFERENCE", "persistent subscription join difference", Kind::Gauge, K::None, "The join difference of a PersistentSubscription.")
        .m("Aeron names it the join difference of a persistent subscription; its source gives no unit or formula for the value.")
        .n("Aeron 1.54.4 does not say.")
        .w("Aeron 1.54.4 does not say.")
        .s("Read it with the persistent subscription's state and its live joined and left counts."),
    arc(116, "PERSISTENT_SUBSCRIPTION_LIVE_LEFT_COUNT", "persistent subscription live left", Kind::Total, K::None, "The number of times a PersistentSubscription has left the live stream.")
        .n("0, or flat.")
        .w("A rise: the subscription keeps falling behind the live stream and going back to replay.")
        .s("Check that the consumer keeps up with the live stream (sub-pos lag) and the archive's replay capacity."),
    arc(117, "PERSISTENT_SUBSCRIPTION_LIVE_JOINED_COUNT", "persistent subscription live joined", Kind::Total, K::None, "The number of times a PersistentSubscription has joined the live stream.")
        .n("1 per start; flat afterwards.")
        .w("A count that keeps rising together with 'live left'.")
        .s("Read it with 'live left'; repeated joins mean the subscription keeps losing the live stream."),
    // ---- cluster: 200 to 241 ----
    clu(200, "CLUSTER_CONSENSUS_MODULE_STATE", "consensus module state", Kind::State, K::Cluster, "The consensus module state.")
        .v(CONSENSUS_STATE)
        .n("ACTIVE.")
        .w("INIT that does not end, SUSPENDED you did not ask for, QUITTING or TERMINATING.")
        .s("Check the cluster's control toggle and election state, and the consensus module's error count."),
    clu(201, "CLUSTER_NODE_ROLE", "cluster node role", Kind::State, K::Cluster, "The cluster node role.")
        .v(ROLE)
        .n("LEADER on exactly one member, FOLLOWER on the others.")
        .w("CANDIDATE that does not end, or two members that both say LEADER.")
        .s("Read the election state and election count; a member that keeps changing role points at an unstable leader or network between members."),
    clu(202, "CLUSTER_CONTROL_TOGGLE", "cluster control toggle", Kind::State, K::Cluster, "The control toggle: how an operator asks the cluster for suspend, resume, snapshot, shutdown or abort.")
        .v(CONTROL_TOGGLE)
        .n("NEUTRAL: ready to accept a new action.")
        .w("SUSPEND or SHUTDOWN or ABORT that stays set: an operator asked for it.")
        .s("Check who issued the action (ClusterTool) and the consensus module's state."),
    clu(203, "CLUSTER_COMMIT_POSITION", "cluster commit-pos", Kind::Position, K::Cluster, "The commit position.")
        .m("The log position the cluster has committed. It only rises; followers and the services track it.")
        .n("Rises while clients send; the same on every member within a short delay.")
        .w("Flat while clients are sending, or a member far behind the others.")
        .s("Compare the value across members and with the clustered service's position; check the election state and the leader's log recording (rec-pos)."),
    clu(204, "CLUSTER_RECOVERY_STATE", "cluster recovery state", Kind::Indicator, K::RecoveryState, "The recovery state for the cluster.")
        .m("Its key holds what the services load on start: the snapshot's leadership term id, log position and timestamp, the cluster id and each service's snapshot recording id. The value is not a measurement.")
        .s("The related list links the snapshot recordings; use them to check the snapshots exist in the archive (Recordings tab)."),
    clu(205, "CLUSTER_SNAPSHOT_COUNTER", "cluster snapshots", Kind::Total, K::Cluster, "The count of snapshots taken.")
        .n("Rises by one for each snapshot you took or scheduled.")
        .s("A snapshot that never happens leaves recovery long: check the control toggle and the snapshot duration counters."),
    clu(207, "CLUSTER_ELECTION_STATE", "cluster election state", Kind::State, K::Cluster, "The election state counter.")
        .v(ELECTION_STATE)
        .n("CLOSED once a leader is established.")
        .w("Any state other than CLOSED for long, or a state that keeps changing.")
        .s("Read the election count, node role and the members' commit positions; a stuck election usually means too few members reachable or logs that cannot be reconciled."),
    clu(208, "CLUSTER_BACKUP_STATE", "backup state", Kind::State, K::Cluster, "The backup state.")
        .v(BACKUP_STATE)
        .n("BACKING_UP between queries.")
        .w("RESET_BACKUP that keeps recurring, or CLOSED when it should run.")
        .s("Check the backup's error count and its query deadline."),
    clu(209, "CLUSTER_BACKUP_LIVE_LOG_POSITION", "backup live log position", Kind::Position, K::Cluster, "The live log position of the backup.")
        .m("How far the backup has recorded the cluster's live log.")
        .w("Flat while the cluster commit position advances: the backup is not keeping up.")
        .s("Compare with the cluster's commit position."),
    clu(210, "CLUSTER_BACKUP_QUERY_DEADLINE", "backup query deadline", Kind::Timestamp, K::Cluster, "The next query deadline of the backup.")
        .w("A deadline far in the past: the backup is not making its queries.")
        .s("Check the backup's state and error count."),
    clu(211, "CLUSTER_BACKUP_ERROR_COUNT", "backup errors", Kind::Errors, K::Cluster, "The number of errors that have occurred in the backup."),
    clu(212, "CLUSTER_CONSENSUS_MODULE_ERROR_COUNT", "consensus module errors", Kind::Errors, K::Cluster, "The consensus module error count."),
    clu(213, "CLUSTER_CLIENT_TIMEOUT_COUNT", "cluster client timeouts", Kind::Total, K::Cluster, "The number of cluster clients which have been timed out.")
        .n("0.")
        .w("Any rise: a cluster client stopped talking to the cluster long enough to be dropped.")
        .s("Find the client process; check its connection to the leader and its keep-alives."),
    clu(214, "CLUSTER_INVALID_REQUEST_COUNT", "cluster invalid requests", Kind::Total, K::Cluster, "The number of invalid requests which the cluster has received.")
        .n("0.")
        .w("Any rise: a client sends requests the cluster rejects.")
        .s("Check the consensus module's error log for the rejected requests."),
    clu(215, "CLUSTER_CLUSTERED_SERVICE_ERROR_COUNT", "clustered service errors", Kind::Errors, K::ClusterService, "The clustered service error count."),
    clu(216, "CLUSTER_MAX_CYCLE_TIME", "consensus module max cycle time", Kind::Max, K::Cluster, "The max duty cycle time of the consensus module."),
    clu(217, "CLUSTER_CYCLE_TIME_THRESHOLD_EXCEEDED", "consensus module cycle threshold exceeded", Kind::Exceeded, K::Cluster, "The count of cycle time threshold exceeded of the consensus module."),
    clu(218, "CLUSTER_CLUSTERED_SERVICE_MAX_CYCLE_TIME", "service max cycle time", Kind::Max, K::ClusterService, "The max duty cycle time of the service container."),
    clu(219, "CLUSTER_CLUSTERED_SERVICE_CYCLE_TIME_THRESHOLD_EXCEEDED", "service cycle threshold exceeded", Kind::Exceeded, K::ClusterService, "The count of cycle time threshold exceeded of the service container."),
    // ---- listed only: standby and transition module ----
    lst(220, "CLUSTER_STANDBY_STATE", Area::Cluster, "The type id of the counter used for the cluster standby state."),
    lst(221, "CLUSTER_STANDBY_ERROR_COUNT", Area::Cluster, "Counter type id for the clustered service error count (as AeronCounters.java words it)."),
    lst(222, "CLUSTER_STANDBY_HEARTBEAT_RESPONSE_COUNT", Area::Cluster, "Counter type for responses to heartbeat request from the cluster."),
    lst(223, "CLUSTER_STANDBY_CONTROL_TOGGLE", Area::Cluster, "Standby control toggle type id."),
    lst(224, "TRANSITION_MODULE_STATE", Area::Cluster, "The type id of the counter used for transition module state."),
    lst(226, "TRANSITION_MODULE_ERROR_COUNT", Area::Cluster, "Counter type id for the transition module error count."),
    lst(227, "CLUSTER_STANDBY_MAX_CYCLE_TIME", Area::Cluster, "The max duty cycle time of the cluster standby."),
    lst(228, "CLUSTER_STANDBY_CYCLE_TIME_THRESHOLD_EXCEEDED", Area::Cluster, "The count of cycle time threshold exceeded of the cluster standby."),
    lst(229, "TRANSITION_MODULE_MAX_CYCLE_TIME", Area::Cluster, "The max duty cycle time of the transition module."),
    lst(230, "TRANSITION_MODULE_CYCLE_TIME_THRESHOLD_EXCEEDED", Area::Cluster, "The count of cycle time threshold exceeded of the transition module."),
    lst(231, "CLUSTER_STANDBY_SOURCE_MEMBER_ID", Area::Cluster, "Makes visible the member id the cluster standby currently uses as a source for the cluster log."),
    // ---- cluster, continued ----
    clu(232, "CLUSTER_STANDBY_SNAPSHOT_COUNTER", "standby snapshots received", Kind::Total, K::Cluster, "The count of standby snapshots received."),
    clu(233, "NODE_CONTROL_TOGGLE", "node control toggle", Kind::State, K::Cluster, "The counter used for handling node specific operations.")
        .v(NODE_TOGGLE)
        .n("NEUTRAL: ready to accept a new action.")
        .w("An action that stays set.")
        .s("Check who issued it (ClusterTool) and the consensus module's state."),
    clu(234, "CLUSTER_TOTAL_MAX_SNAPSHOT_DURATION", "snapshot max duration", Kind::Max, K::Cluster, "The maximum total snapshot duration.")
        .m("The longest a snapshot of the whole cluster took, in nanoseconds (the counter's label says 'in ns')."),
    clu(235, "CLUSTER_TOTAL_SNAPSHOT_DURATION_THRESHOLD_EXCEEDED", "snapshot duration threshold exceeded", Kind::Exceeded, K::Cluster, "The count of times the total snapshot duration has exceeded the threshold.")
        .m("How many snapshots took longer than the configured threshold.")
        .s("Check the services' own snapshot durations and the archive's write times."),
    clu(236, "CLUSTERED_SERVICE_MAX_SNAPSHOT_DURATION", "service snapshot max duration", Kind::Max, K::ClusterService, "The maximum snapshot duration for a given clustered service.")
        .m("The longest a snapshot of this clustered service took, in nanoseconds."),
    clu(237, "CLUSTERED_SERVICE_SNAPSHOT_DURATION_THRESHOLD_EXCEEDED", "service snapshot threshold exceeded", Kind::Exceeded, K::ClusterService, "The count of times the snapshot duration of a given clustered service has exceeded the threshold.")
        .m("How many snapshots of this service took longer than the configured threshold."),
    clu(238, "CLUSTER_ELECTION_COUNT", "cluster election count", Kind::Total, K::Cluster, "The number of elections that have occurred.")
        .n("1 per start; flat afterwards.")
        .w("A count that keeps rising: leadership is unstable.")
        .s("Check the network between members, member pauses (cycle times) and the leader's logs at the times of the rise."),
    clu(239, "CLUSTER_LEADERSHIP_TERM_ID", "leadership term id", Kind::Id, K::Cluster, "The cluster leadership term id.")
        .m("The id of the current leadership term; it rises with each election.")
        .n("The same on every member.")
        .w("Members that disagree, or a term that keeps rising.")
        .s("Compare across members with the election count."),
    clu(240, "CLUSTER_BACKUP_SNAPSHOT_RETRIEVE_COUNT", "backup snapshots retrieved", Kind::Total, K::Cluster, "The number of snapshots downloaded by the backup."),
    clu(241, "CLUSTER_SESSION", "cluster-session", Kind::Id, K::ClusterSession, "Tracking Cluster clients (since 1.49.0).")
        .m("One per cluster client session; the value is the cluster session id, and the key holds the cluster id and the same session id.")
        .n("One per connected cluster client.")
        .w("One for a client that has gone away.")
        .s("Match the label's session details to the client process; compare with 'cluster client timeouts'."),
    // ---- listed only: selector and sequencer ----
    lst(300, "SELECTOR_CLIENTS_COUNTER", Area::Application, NAME_ONLY),
    lst(301, "SELECTOR_SUBSCRIPTIONS_COUNTER", Area::Application, NAME_ONLY),
    lst(302, "SELECTOR_MAX_CYCLE_TIME", Area::Application, NAME_ONLY),
    lst(303, "SELECTOR_CYCLE_TIME_THRESHOLD_EXCEEDED", Area::Application, NAME_ONLY),
    lst(500, "SEQUENCER_INDEX_COUNTER", Area::Application, "Sequencer index."),
    lst(501, "SEQUENCER_GROUP_HWM_COUNTER", Area::Application, "Application group last message."),
    lst(502, "SEQUENCER_SESSION_GREATEST_MESSAGE_ID_COUNTER", Area::Application, "Session last message."),
    lst(503, "SEQUENCER_SESSION_MESSAGES_COUNTER", Area::Application, "Session messages."),
    lst(504, "SEQUENCER_SESSION_GREATEST_MESSAGE_TIMESTAMP_COUNTER", Area::Application, "Session last message timestamp."),
    lst(505, "SEQUENCER_CLIENT_SNAPSHOT_ID_COUNTER", Area::Application, "The next snapshot id."),
    lst(507, "SEQUENCER_APPLICATION_SEQUENCE_INDEX_COUNTER", Area::Application, "Sequence index."),
    lst(508, "SEQUENCER_APPLICATION_STATE_COUNTER", Area::Application, "Application state."),
    lst(509, "SEQUENCER_APPLICATION_ERROR_COUNT", Area::Application, "Error count."),
    lst(510, "SEQUENCER_APPLICATION_MAX_SERVICE_TIME", Area::Application, "Max service time."),
    lst(511, "SEQUENCER_APPLICATION_SERVICE_TIME_THRESHOLD_EXCEEDED_COUNT", Area::Application, "The number of times the service time threshold was exceeded."),
    lst(512, "SEQUENCER_APPLICATION_INTERVAL_SERVICE_TIME", Area::Application, "The total service time during the last interval."),
    lst(513, "SEQUENCER_APPLICATION_INTERVAL_MAX_SERVICE_TIME", Area::Application, "The maximum individual service time during the last interval."),
    lst(514, "SEQUENCER_APPLICATION_INTERVAL_TOTAL_INVOCATIONS", Area::Application, "The total number of invocations during the last interval."),
    lst(515, "SEQUENCER_APPLICATION_SNAPSHOT_LOAD_TIME", Area::Application, "The load time, in milliseconds, of a snapshot."),
    lst(516, "SEQUENCER_APPLICATION_SNAPSHOT_STORE_TIME", Area::Application, "The store time, in milliseconds, of a snapshot."),
    lst(517, "SEQUENCER_APPLICATION_TAKE_SNAPSHOT_FAILURES", Area::Application, "The number of 'take snapshot' failures."),
    lst(518, "SEQUENCER_APPLICATION_TAKE_SNAPSHOT_COUNT", Area::Application, "The number of 'take snapshot' instances."),
    lst(519, "SEQUENCER_APPLICATION_SESSION_ID", Area::Application, "The application service's session with the sequencer."),
    lst(520, "SEQUENCER_REPLAY_INDEX_MIN_SEQUENCE_INDEX_COUNTER", Area::Application, "The replay index's minimum sequence index."),
    lst(521, "SEQUENCER_REPLAY_INDEX_MIN_SEQUENCE_LOG_POSITION_COUNTER", Area::Application, "The replay index's minimum log position."),
    lst(522, "SEQUENCER_REPLAY_INDEX_MAX_SEQUENCE_INDEX_COUNTER", Area::Application, "The replay index's maximum sequence index."),
    lst(523, "SEQUENCER_REPLAY_INDEX_MAX_SEQUENCE_LOG_POSITION_COUNTER", Area::Application, "The replay index's maximum log position."),
    lst(524, "SEQUENCER_REPLAY_INDEX_INITIAL_SEQUENCE_INDEX_COUNTER", Area::Application, "The replay index's initial sequence index."),
    lst(525, "SEQUENCER_REPLAY_INDEX_INITIAL_SEQUENCE_LOG_POSITION_COUNTER", Area::Application, "The replay index's initial log position."),
    lst(526, "SEQUENCER_APPLICATION_GREATEST_COMMITTED_MESSAGE_ID_COUNTER", Area::Application, "The greatest committed message id that has been communicated by the Sequencer to the Application."),
    lst(531, "SEQUENCER_REPLAY_SERVICE_SESSION_COUNT", Area::Application, "The number of active replay sessions within the replay service."),
    lst(535, "SEQUENCER_REPLAY_SERVICE_INDEXED_TERM_COUNT", Area::Application, "The number of terms indexed by the cache for the replay service."),
    lst(536, "SEQUENCER_REPLAY_SERVICE_TOTAL_TERM_COUNT", Area::Application, "The total number of terms known to the cache in the replay service."),
    lst(537, "SEQUENCER_REPLAY_SERVICE_REPLAY_JOB", Area::Application, "The replay job."),
    lst(538, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_STORE_OPERATIONS_COUNTER", Area::Application, "The number of active snapshot store operations for the snapshot service."),
    lst(539, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_LOAD_OPERATIONS_COUNTER", Area::Application, "The number of active snapshot load operations for the snapshot service."),
    lst(540, "SEQUENCER_SNAPSHOT_SERVICE_REPLICATING_COUNT", Area::Application, "The number of active snapshot replication operations for the snapshot service."),
    lst(541, "SEQUENCER_APPLICATION_LAST_READ_TIMESTAMP_COUNTER", Area::Application, "The log timestamp of the last message processed by the Application."),
    lst(542, "SEQUENCER_REPLAY_CLIENT_LOG_REPLAY_SEQUENCE_INDEX", Area::Application, "The sequence index read by the log replay client."),
    lst(543, "SEQUENCER_REPLAY_SERVICE_STATE", Area::Application, "The state of the replay service."),
    lst(544, "SEQUENCER_SNAPSHOT_SERVICE_STATE", Area::Application, "The state of the snapshot service."),
    lst(545, "SEQUENCER_REPLAY_SERVICE_MAX_CYCLE_TIME_COUNTER", Area::Application, "The max duty cycle time of the replay-service agent."),
    lst(546, "SEQUENCER_REPLAY_SERVICE_CYCLE_TIME_THRESHOLD_EXCEEDED", Area::Application, "The count of cycle time threshold exceeded of a replay-service agent."),
    lst(547, "SEQUENCER_SNAPSHOT_SERVICE_MAX_CYCLE_TIME_COUNTER", Area::Application, "The max duty cycle time of the snapshot-service agent."),
    lst(548, "SEQUENCER_SNAPSHOT_SERVICE_CYCLE_TIME_THRESHOLD_EXCEEDED", Area::Application, "The count of cycle time threshold exceeded of a snapshot-service agent."),
    lst(549, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_SESSIONS_COUNTER", Area::Application, "The number of currently connected sessions on the snapshot service."),
    lst(550, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_ADMIN_OPERATIONS_COUNTER", Area::Application, "The number of active snapshot admin operations (delete / invalidate / revalidate) for the snapshot service."),
    lst(551, "SEQUENCER_SNAPSHOT_SERVICE_QUEUED_OPERATIONS", Area::Application, "The number of operations queued but not yet started across all sessions on the snapshot service."),
    lst(552, "SEQUENCER_SNAPSHOT_SERVICE_STORE_ERROR_COUNT", Area::Application, "The number of terminal store-operation errors on the snapshot service."),
    lst(553, "SEQUENCER_SNAPSHOT_SERVICE_LOAD_ERROR_COUNT", Area::Application, "The number of terminal load-operation errors on the snapshot service."),
    lst(554, "SEQUENCER_SNAPSHOT_SERVICE_LIST_ERROR_COUNT", Area::Application, "The number of terminal list-operation errors on the snapshot service."),
    lst(555, "SEQUENCER_SNAPSHOT_SERVICE_ADMIN_ERROR_COUNT", Area::Application, "The number of terminal admin-operation (delete / invalidate / revalidate) errors on the snapshot service."),
    lst(556, "SEQUENCER_SNAPSHOT_SERVICE_STORAGE_MODULE_ERROR_COUNT", Area::Application, "The number of storage-module errors surfaced to the snapshot service."),
    lst(557, "SEQUENCER_APPLICATION_SNAPSHOT_LAST_STORED_SEQUENCE_INDEX", Area::Application, "The sequence index of the last snapshot stored by the application."),
    lst(558, "SEQUENCER_APPLICATION_SNAPSHOT_LAST_LOADED_SEQUENCE_INDEX", Area::Application, "The sequence index of the last snapshot loaded by the application."),
    lst(559, "SEQUENCER_APPLICATION_SNAPSHOT_ACTIVITY_STATE", Area::Application, "The application's current snapshot activity state (0 = idle, 1 = storing, 2 = loading)."),
    lst(560, "SEQUENCER_APPLICATION_SNAPSHOT_LOAD_ERROR_COUNT", Area::Application, "The number of snapshot load failures observed by the application."),
    lst(561, "SEQUENCER_SNAPSHOT_SERVICE_TOTAL_STORE_OPERATIONS_COUNTER", Area::Application, "The total number of snapshot store operations requested on the snapshot service."),
    lst(562, "SEQUENCER_SNAPSHOT_SERVICE_TOTAL_LOAD_OPERATIONS_COUNTER", Area::Application, "The total number of snapshot load operations requested on the snapshot service."),
    lst(563, "SEQUENCER_SNAPSHOT_SERVICE_TOTAL_LIST_OPERATIONS_COUNTER", Area::Application, "The total number of snapshot list operations requested on the snapshot service."),
    lst(564, "SEQUENCER_SNAPSHOT_SERVICE_TOTAL_FIND_LATEST_OPERATIONS_COUNTER", Area::Application, "The total number of snapshot find-latest operations requested on the snapshot service."),
    lst(565, "SEQUENCER_SNAPSHOT_SERVICE_TOTAL_ADMIN_OPERATIONS_COUNTER", Area::Application, "The total number of snapshot admin operations (delete / invalidate / revalidate) requested on the snapshot service."),
    lst(566, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_LIST_OPERATIONS_COUNTER", Area::Application, "The number of active snapshot list operations for the snapshot service."),
    lst(567, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_FIND_LATEST_OPERATIONS_COUNTER", Area::Application, "The number of active snapshot find-latest operations for the snapshot service."),
    lst(568, "SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_DESCRIBE_OPERATIONS_COUNTER", Area::Application, "The number of active describe operations in the snapshot service."),
    lst(569, "SEQUENCER_SNAPSHOT_SERVICE_TOTAL_DESCRIBE_OPERATIONS_COUNTER", Area::Application, "The total number of describe operations in the snapshot service."),
    lst(570, "SEQUENCER_SNAPSHOT_SERVICE_DESCRIBE_ERROR_COUNT", Area::Application, "The number of terminal describe-operation errors on the snapshot service."),
];
