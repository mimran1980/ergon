//! The driver's system counters, ids 0 to 45 (`AeronCounters.SYSTEM_COUNTER_ID_*`,
//! `SystemCounterDescriptor`). The driver allocates them first, in id order, so a
//! system counter's id in the counters buffer is its system counter id.
//! `tracks` is the constant's description in `AeronCounters.java`.

use super::{Area, Doc, KeyLayout, Kind};

const fn sys(
    id: i32,
    constant: &'static str,
    name: &'static str,
    kind: Kind,
    tracks: &'static str,
) -> Doc {
    Doc::new(
        id,
        constant,
        name,
        Area::Driver,
        kind,
        KeyLayout::None,
        tracks,
    )
}

const CYCLE_NORMAL: &str = "Far below the threshold, whose property is aeron.driver.<agent>.cycle.threshold (conductor, sender or receiver).";

/// One entry per system counter id, in id order.
pub(super) static DOCS: [Doc; 46] = [
    sys(0, "BYTES_SENT", "bytes sent", Kind::Total, "Bytes sent over the network.")
        .m("Total bytes this driver has sent on the wire since it started.")
        .n("Rises with outbound traffic; the per-second change is the send rate.")
        .w("Flat while publications are active, so the sender is stalled; or a rate far above the expected load.")
        .s("Compare the per-second change with the peer's 'Bytes received'; if sent rises and the peer's does not, look at the network between them."),
    sys(1, "BYTES_RECEIVED", "bytes received", Kind::Total, "Bytes sent over the network (the constant's description repeats the one for bytes sent; the counter counts bytes received).")
        .m("Total bytes this driver has received from the wire since it started.")
        .n("Rises with inbound traffic; the per-second change is the receive rate.")
        .w("Flat while the peers say they are sending.")
        .s("Compare the per-second change with the sender's 'Bytes sent'; a gap is loss or a blocked path (see 'NAKs sent' and the Loss tab)."),
    sys(2, "RECEIVER_PROXY_FAILS", "receiver proxy fails", Kind::Total, "Failed offers to the receiver proxy.")
        .flat()
        .m("Times the driver could not hand a command to the receiver agent because its command queue was full.")
        .n("0.")
        .w("Any rise: the receiver agent is not draining its queue.")
        .s("Check the receiver's max cycle time and its 'exceeded' counter; see whether the receiver thread is starved of CPU."),
    sys(3, "SENDER_PROXY_FAILS", "sender proxy fails", Kind::Total, "Failed offers to the sender proxy.")
        .flat()
        .m("Times the driver could not hand a command to the sender agent because its command queue was full.")
        .n("0.")
        .w("Any rise: the sender agent is not draining its queue.")
        .s("Check the sender's max cycle time and its 'exceeded' counter; see whether the sender thread is starved of CPU."),
    sys(4, "CONDUCTOR_PROXY_FAILS", "conductor proxy fails", Kind::Total, "Failed offers to the conductor proxy.")
        .flat()
        .m("Times the driver could not hand a command to the conductor agent because its command queue was full.")
        .n("0.")
        .w("Any rise: the conductor agent is not draining its queue.")
        .s("Check the conductor's max cycle time and its 'exceeded' counter; see whether the conductor thread is starved of CPU."),
    sys(5, "NAK_MESSAGES_SENT", "NAKs sent", Kind::Total, "NAKs sent back to senders requesting re-transmits.")
        .m("Negative acknowledgements this driver's receiver sent because it saw a gap in a stream.")
        .n("0 or very low on a clean network.")
        .w("A steady rise: packets are being lost or reordered on the way in.")
        .s("Open the Loss tab for the streams and sources; check the network path, NIC drops and socket buffer sizes on this host, and the sender's 'Retransmits sent'."),
    sys(6, "NAK_MESSAGES_RECEIVED", "NAKs received", Kind::Total, "NAKs received from receivers requesting re-transmits.")
        .m("Negative acknowledgements this driver's sender received from receivers that saw gaps.")
        .n("0 or very low on a clean network.")
        .w("A steady rise: receivers are missing data this host sent.")
        .s("Check 'Retransmits sent' follows it, then the receivers' 'NAKs sent' and the network path to them."),
    sys(7, "STATUS_MESSAGES_SENT", "status messages sent", Kind::Total, "Status messages sent back to senders for flow control.")
        .m("Flow-control status messages this driver's receiver sent to senders.")
        .n("Rises while subscribers consume data.")
        .w("Flat while an image is active: the sender will stop at its flow-control limit.")
        .s("Check the subscribers' positions on the Streams tab and whether the receiver agent is stalled."),
    sys(8, "STATUS_MESSAGES_RECEIVED", "status messages received", Kind::Total, "Status messages received from receivers for flow control.")
        .m("Flow-control status messages this driver's sender received from receivers.")
        .n("Rises while receivers consume data.")
        .w("Flat while publications are active: the sender's limit is not advancing and publishers see back pressure.")
        .s("Check the receivers' 'status messages sent' and the network path back from them; compare 'Sender flow control limits'."),
    sys(9, "HEARTBEATS_SENT", "heartbeats sent", Kind::Total, "Heartbeat data frames sent to indicate liveness in the absence of data to send.")
        .m("Data-less frames the sender sent to show a publication is alive when it has nothing to send.")
        .n("Rises slowly on an idle publication.")
        .w("Flat on a publication that should be alive, or a rate far above the idle one.")
        .s("Compare with the peer's 'Heartbeats received'; a mismatch is loss on the path."),
    sys(10, "HEARTBEATS_RECEIVED", "heartbeats received", Kind::Total, "Heartbeat data frames received to indicate liveness in the absence of data to send.")
        .m("Data-less frames the receiver got from senders to show their publications are alive.")
        .n("Rises slowly on an idle stream.")
        .w("Flat on an idle stream that should be alive: its image may time out.")
        .s("Compare with the sender's 'Heartbeats sent'; see the image liveness timeout (aeron.image.liveness.timeout)."),
    sys(11, "RETRANSMITS_SENT", "retransmits sent", Kind::Total, "Data packets re-transmitted as a result of NAKs.")
        .m("Packets the sender sent again because a receiver NAKed them.")
        .n("0 or very low.")
        .w("A steady rise: the path to a receiver loses data.")
        .s("Read it with 'NAKs received' and 'Retransmitted bytes'; check 'Retransmit Pool Overflow count' for retransmits that were refused."),
    sys(12, "FLOW_CONTROL_UNDER_RUNS", "flow control under runs", Kind::Total, "Packets received which under-run the current flow control window for images.")
        .m("Packets that arrived behind the receiver's current window (data it had already moved past).")
        .n("0 or very low.")
        .w("A rise: stale or duplicated packets are arriving, for instance after retransmits or a slow receiver.")
        .s("Read it with the Loss tab and 'Retransmits sent'; check the subscribers' lag on the Streams tab."),
    sys(13, "FLOW_CONTROL_OVER_RUNS", "flow control over runs", Kind::Total, "Packets received which over-run the current flow control window for images.")
        .m("Packets that arrived beyond the receiver's current window (data further ahead than it will accept).")
        .n("0 or very low.")
        .w("A rise: a sender is sending past the window the receiver advertised.")
        .s("Check the receiver window and the sender's flow-control settings, and the subscribers' lag on the Streams tab."),
    sys(14, "INVALID_PACKETS", "invalid packets", Kind::Total, "Invalid packets received.")
        .flat()
        .m("Packets the driver discarded because they did not parse as Aeron frames.")
        .n("0.")
        .w("Any rise: something is sending non-Aeron or corrupted traffic to a port the driver listens on.")
        .s("Find the sender with a packet capture on the endpoint port, and check the Errors tab at the same time."),
    sys(15, "ERRORS", "errors", Kind::Errors, "Errors observed by the driver and an indication to read the distinct error log.")
        .flat()
        .m("Number of errors the driver logged; each distinct error is in the driver's error log.")
        .s("Open the Errors tab: it lists each distinct error with its count and first and last time. Read the newest first."),
    sys(16, "SHORT_SENDS", "short sends", Kind::Total, "Socket send operations which resulted in less than the packet length being sent.")
        .flat()
        .m("Times the operating system sent fewer bytes than the packet's length.")
        .n("0.")
        .w("Any rise: the socket send path is under pressure.")
        .s("Check the socket send buffer size and NIC or kernel send errors on this host."),
    sys(17, "FREE_FAILS", "free fails", Kind::Total, "Attempts to free log buffers no longer required by the driver which are still held by clients.")
        .m("Times the driver tried to free a log buffer a client still had mapped.")
        .n("0 or very low.")
        .w("A rise that does not stop: clients keep resources the driver wants back.")
        .s("Find clients that hold on to closed publications or images (see the client heartbeats on the Counters tab)."),
    sys(18, "SENDER_FLOW_CONTROL_LIMITS", "sender flow control limits", Kind::Total, "The times a sender has entered the state of being back-pressured when it could have sent faster.")
        .flat()
        .m("Back-pressure events: times the sender reached the limit flow control gave it while it could have sent more.")
        .n("0, or flat on a stream whose receivers keep up.")
        .w("A rise: receivers are not consuming or acknowledging fast enough for the sender.")
        .s("Open the Streams tab and look at the slowest subscriber and the publisher's headroom; see the per-stream 'snd-bpe' counter for which stream."),
    sys(19, "UNBLOCKED_PUBLICATIONS", "unblocked publications", Kind::Total, "The times a publication has been unblocked after a client failed to complete an offer within a timeout.")
        .flat()
        .m("Times the driver forced a publication forward because a client started an offer and did not finish it in time.")
        .n("0.")
        .w("Any rise: a publishing client stalled or died in the middle of an offer.")
        .s("Find the publishing client that stalled around the time of the rise; the timeout is aeron.publication.unblock.timeout."),
    sys(20, "UNBLOCKED_COMMANDS", "unblocked commands", Kind::Total, "The times a command has been unblocked after a client failed to complete an offer within a timeout.")
        .flat()
        .m("Times the driver skipped a client command whose write to the command buffer was never completed.")
        .n("0.")
        .w("Any rise: a client stalled or died while sending a command to the driver.")
        .s("Find the client that stalled around the time of the rise; check the Errors tab."),
    sys(21, "POSSIBLE_TTL_ASYMMETRY", "possible TTL asymmetry", Kind::Total, "The times the channel endpoint detected a possible TTL asymmetry between its config and new connection.")
        .m("Times a new connection's TTL looked different from this endpoint's configured TTL.")
        .n("0.")
        .w("Any rise: peers on a multicast channel are configured with different TTLs.")
        .s("Compare the ttl in the channel URIs on both ends."),
    sys(22, "CONTROLLABLE_IDLE_STRATEGY", "controllable idle strategy", Kind::State, "The status of the ControllableIdleStrategy if configured.")
        .m("The status of the driver's controllable idle strategy, if one is configured; it is a code Aeron's source does not decode here.")
        .n("Whatever you set it to; 0 when no controllable idle strategy is configured.")
        .w("A value you did not set.")
        .s("Check which idle strategy the driver was started with (aeron.threading.mode and the idle strategy properties)."),
    sys(23, "LOSS_GAP_FILLS", "loss gap fills", Kind::Total, "The times a loss gap has been filled when NAKs have been disabled.")
        .m("Times a receiver filled a gap with padding instead of asking for a retransmit, because NAKs are disabled for the channel.")
        .n("0 unless NAKs are disabled on purpose.")
        .w("Any rise: data in those gaps was dropped on purpose and never delivered.")
        .s("Check the channel's loss handling (unicast NAK disabled, or a multicast loss generator) and the Loss tab."),
    sys(24, "CLIENT_TIMEOUTS", "client timeouts", Kind::Total, "The Aeron clients that have timed out without a graceful close.")
        .flat()
        .m("Clients the driver dropped because their heartbeat stopped for longer than the client liveness timeout.")
        .n("0.")
        .w("Any rise: a client process died, hung or was starved of CPU long enough to miss its heartbeats.")
        .s("Find the client by its owner id on the Counters tab (its 'client-heartbeat' counter is gone once it times out); the timeout is aeron.client.liveness.timeout (see the Driver tab)."),
    sys(25, "RESOLUTION_CHANGES", "resolution changes", Kind::Total, "The times a connection endpoint has been re-resolved resulting in a change.")
        .m("Times a hostname in a channel resolved to a different address than before.")
        .n("0, or rare when addresses move on purpose.")
        .w("A rise that was not planned: DNS answers are changing under the driver.")
        .s("Check the name service for the endpoints involved."),
    sys(26, "CONDUCTOR_MAX_CYCLE_TIME", "conductor max cycle time", Kind::Max, "The maximum time spent by the conductor between work cycles.")
        .gauge()
        .n(CYCLE_NORMAL),
    sys(27, "CONDUCTOR_CYCLE_TIME_THRESHOLD_EXCEEDED", "conductor cycle threshold exceeded", Kind::Exceeded, "The number of times the cycle time threshold has been exceeded by the conductor in its work cycle.").flat(),
    sys(28, "SENDER_MAX_CYCLE_TIME", "sender max cycle time", Kind::Max, "The maximum time spent by the sender between work cycles.")
        .gauge()
        .n(CYCLE_NORMAL),
    sys(29, "SENDER_CYCLE_TIME_THRESHOLD_EXCEEDED", "sender cycle threshold exceeded", Kind::Exceeded, "The number of times the cycle time threshold has been exceeded by the sender in its work cycle.").flat(),
    sys(30, "RECEIVER_MAX_CYCLE_TIME", "receiver max cycle time", Kind::Max, "The maximum time spent by the receiver between work cycles.")
        .gauge()
        .n(CYCLE_NORMAL),
    sys(31, "RECEIVER_CYCLE_TIME_THRESHOLD_EXCEEDED", "receiver cycle threshold exceeded", Kind::Exceeded, "The number of times the cycle time threshold has been exceeded by the receiver in its work cycle.").flat(),
    sys(32, "NAME_RESOLVER_MAX_TIME", "name resolver max time", Kind::Max, "The maximum time spent by the NameResolver in one of its operations.")
        .m("The longest a single name resolution took, in nanoseconds.")
        .n("Small: resolution is normally quick.")
        .w("Large: a lookup blocked the thread that asked for it.")
        .s("Check the DNS or name service the driver uses, and the 'exceeded' counter beside it."),
    sys(33, "NAME_RESOLVER_TIME_THRESHOLD_EXCEEDED", "name resolver threshold exceeded", Kind::Exceeded, "The number of times the time threshold has been exceeded by the NameResolver.")
        .m("How many name resolutions took longer than the configured threshold.")
        .s("Line up the times it rises with a slow DNS or name service; see 'name resolver max time'."),
    sys(34, "AERON_VERSION", "Aeron version", Kind::Id, "The version of the media driver.")
        .m("The driver's version, composed as major << 16 | minor << 8 | patch; the decoded version is shown beside the value.")
        .n("The version you deployed.")
        .w("A version that differs from this tool's (the Driver tab and the health line say so).")
        .s("Check that driver, clients and this tool are one release; counters of a newer driver may be shown as unknown."),
    sys(35, "BYTES_CURRENTLY_MAPPED", "bytes currently mapped", Kind::Gauge, "The total number of bytes currently mapped in log buffers, the CnC file, and loss report.")
        .m("Memory the driver has mapped for log buffers, the CnC file and the loss report right now.")
        .n("Grows with the number of publications and images, and falls when they close.")
        .w("Grows without bound, or approaches the limit of the memory filesystem (for example /dev/shm).")
        .s("Check for publications and images that never close on the Streams tab, and free space on the filesystem holding the aeron directory."),
    sys(36, "RETRANSMITTED_BYTES", "retransmitted bytes", Kind::Total, "The minimum bound on the number of bytes re-transmitted as a result of NAKs.")
        .m("A lower bound on the bytes sent again after NAKs.")
        .n("0 or very low.")
        .w("A steady rise: a receiver keeps losing data.")
        .s("Read it with 'Retransmits sent' and 'NAKs received'; compare with 'Bytes sent' to see the share of traffic that is repair."),
    sys(37, "RETRANSMIT_OVERFLOW", "retransmit overflow", Kind::Total, "The number of times that the retransmit pool has been overflowed.")
        .flat()
        .m("Times a retransmit could not be queued because the sender's retransmit pool was full.")
        .n("0.")
        .w("Any rise: more retransmits were wanted than the sender can handle at once.")
        .s("Look for heavy loss on the path (NAKs received, Loss tab); repair of that loss is being refused."),
    sys(38, "ERROR_FRAMES_RECEIVED", "error frames received", Kind::Total, "The number of error frames received by this driver.")
        .flat()
        .m("Error frames this driver received from a peer.")
        .n("0.")
        .w("Any rise: a peer is rejecting this driver's traffic.")
        .s("Read the error log on this host and on the peer at the same time."),
    sys(39, "ERROR_FRAMES_SENT", "error frames sent", Kind::Total, "The number of error frames sent by this driver.")
        .m("Error frames this driver sent to a peer.")
        .n("0.")
        .w("Any rise: this driver is rejecting a peer's traffic.")
        .s("Read this host's error log for the reason and the peer's endpoint."),
    sys(40, "PUBLICATIONS_REVOKED", "publications revoked", Kind::Total, "The number of publications that have been revoked.")
        .m("Publications that were revoked.")
        .n("0 unless revoking is part of your operation.")
        .w("Any rise you did not cause.")
        .s("Find which client revoked the publication; the Errors tab may say."),
    sys(41, "PUBLICATION_IMAGES_REVOKED", "publication images revoked", Kind::Total, "The number of publication images that have been revoked.")
        .m("Images on this host that were revoked after their publication was revoked.")
        .n("0 unless revoking is part of your operation.")
        .w("Any rise you did not cause.")
        .s("Read it with 'publications revoked' on the publishing host."),
    sys(42, "IMAGES_REJECTED", "images rejected", Kind::Total, "The number of images that have been rejected.")
        .flat()
        .m("Images a subscriber rejected.")
        .n("0 unless rejecting is part of your operation.")
        .w("Any rise you did not cause.")
        .s("Check the subscribing clients and the error log on both hosts."),
    sys(43, "CONTROL_PROTOCOL_VERSION", "control protocol version", Kind::Id, "The control protocol between clients and media driver (since 1.49.0).")
        .m("The version of the protocol clients use to talk to this driver.")
        .n("The version of the clients you deployed.")
        .w("A version your clients do not support.")
        .s("Check that clients and driver are one release."),
    sys(44, "STATUS_MESSAGES_REJECTED", "status messages rejected", Kind::Total, "Status messages that are rejected while being outside the send window, i.e. being behind or ahead of the snd-pos by more than one term (since 1.51.0).")
        .m("Status messages the sender ignored because they were more than one term behind or ahead of its sender position.")
        .n("0.")
        .w("Any rise: a receiver is sending status messages for a different or confused position.")
        .s("Check the receivers of the stream and the sender position on the Streams tab; read the error logs on both ends."),
    sys(45, "NATIVE_RESOURCE_AGENT_PROXY_FAILS", "native resource agent proxy fails", Kind::Total, "Failed offers to the native resource agent proxy (since 1.51.0).")
        .flat()
        .m("Times the driver could not hand a command to its native resource agent because its queue was full.")
        .n("0.")
        .w("Any rise: that agent is not draining its queue.")
        .s("Check the driver's other agent cycle times for a stall."),
];
