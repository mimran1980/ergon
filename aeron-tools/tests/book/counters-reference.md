These entries are Aeron 1.54.3's counters, each tied to the constant in
`AeronCounters.java` it comes from. `documented` means the constant has a
description there and code in the Aeron tree allocates the counter; `listed only`
means the constant is there and nothing else in the tree uses it.

### System counters (type id 0)

Found by their counter id, which is their system counter id: the driver allocates them first, in this order.

| Counter | What it counts, and what the value means | Normal | Worrying | Check next |
|---|---|---|---|---|
| bytes sent `id 0` | Bytes sent over the network. Total bytes this driver has sent on the wire since it started. | Rises with outbound traffic; the per-second change is the send rate. | Flat while publications are active, so the sender is stalled; or a rate far above the expected load. | Compare the per-second change with the peer's 'Bytes received'; if sent rises and the peer's does not, look at the network between them. |
| bytes received `id 1` | Bytes sent over the network (the constant's description repeats the one for bytes sent; the counter counts bytes received). Total bytes this driver has received from the wire since it started. | Rises with inbound traffic; the per-second change is the receive rate. | Flat while the peers say they are sending. | Compare the per-second change with the sender's 'Bytes sent'; a gap is loss or a blocked path (see 'NAKs sent' and the Loss tab). |
| receiver proxy fails `id 2` | Failed offers to the receiver proxy. Times the driver could not hand a command to the receiver agent because its command queue was full. | 0. | Any rise: the receiver agent is not draining its queue. | Check the receiver's max cycle time and its 'exceeded' counter; see whether the receiver thread is starved of CPU. |
| sender proxy fails `id 3` | Failed offers to the sender proxy. Times the driver could not hand a command to the sender agent because its command queue was full. | 0. | Any rise: the sender agent is not draining its queue. | Check the sender's max cycle time and its 'exceeded' counter; see whether the sender thread is starved of CPU. |
| conductor proxy fails `id 4` | Failed offers to the conductor proxy. Times the driver could not hand a command to the conductor agent because its command queue was full. | 0. | Any rise: the conductor agent is not draining its queue. | Check the conductor's max cycle time and its 'exceeded' counter; see whether the conductor thread is starved of CPU. |
| NAKs sent `id 5` | NAKs sent back to senders requesting re-transmits. Negative acknowledgements this driver's receiver sent because it saw a gap in a stream. | 0 or very low on a clean network. | A steady rise: packets are being lost or reordered on the way in. | Open the Loss tab for the streams and sources; check the network path, NIC drops and socket buffer sizes on this host, and the sender's 'Retransmits sent'. |
| NAKs received `id 6` | NAKs received from receivers requesting re-transmits. Negative acknowledgements this driver's sender received from receivers that saw gaps. | 0 or very low on a clean network. | A steady rise: receivers are missing data this host sent. | Check 'Retransmits sent' follows it, then the receivers' 'NAKs sent' and the network path to them. |
| status messages sent `id 7` | Status messages sent back to senders for flow control. Flow-control status messages this driver's receiver sent to senders. | Rises while subscribers consume data. | Flat while an image is active: the sender will stop at its flow-control limit. | Check the subscribers' positions on the Streams tab and whether the receiver agent is stalled. |
| status messages received `id 8` | Status messages received from receivers for flow control. Flow-control status messages this driver's sender received from receivers. | Rises while receivers consume data. | Flat while publications are active: the sender's limit is not advancing and publishers see back pressure. | Check the receivers' 'status messages sent' and the network path back from them; compare 'Sender flow control limits'. |
| heartbeats sent `id 9` | Heartbeat data frames sent to indicate liveness in the absence of data to send. Data-less frames the sender sent to show a publication is alive when it has nothing to send. | Rises slowly on an idle publication. | Flat on a publication that should be alive, or a rate far above the idle one. | Compare with the peer's 'Heartbeats received'; a mismatch is loss on the path. |
| heartbeats received `id 10` | Heartbeat data frames received to indicate liveness in the absence of data to send. Data-less frames the receiver got from senders to show their publications are alive. | Rises slowly on an idle stream. | Flat on an idle stream that should be alive: its image may time out. | Compare with the sender's 'Heartbeats sent'; see the image liveness timeout (aeron.image.liveness.timeout). |
| retransmits sent `id 11` | Data packets re-transmitted as a result of NAKs. Packets the sender sent again because a receiver NAKed them. | 0 or very low. | A steady rise: the path to a receiver loses data. | Read it with 'NAKs received' and 'Retransmitted bytes'; check 'Retransmit Pool Overflow count' for retransmits that were refused. |
| flow control under runs `id 12` | Packets received which under-run the current flow control window for images. Packets that arrived behind the receiver's current window (data it had already moved past). | 0 or very low. | A rise: stale or duplicated packets are arriving, for instance after retransmits or a slow receiver. | Read it with the Loss tab and 'Retransmits sent'; check the subscribers' lag on the Streams tab. |
| flow control over runs `id 13` | Packets received which over-run the current flow control window for images. Packets that arrived beyond the receiver's current window (data further ahead than it will accept). | 0 or very low. | A rise: a sender is sending past the window the receiver advertised. | Check the receiver window and the sender's flow-control settings, and the subscribers' lag on the Streams tab. |
| invalid packets `id 14` | Invalid packets received. Packets the driver discarded because they did not parse as Aeron frames. | 0. | Any rise: something is sending non-Aeron or corrupted traffic to a port the driver listens on. | Find the sender with a packet capture on the endpoint port, and check the Errors tab at the same time. |
| errors `id 15` | Errors observed by the driver and an indication to read the distinct error log. Number of errors the driver logged; each distinct error is in the driver's error log. | 0. | Any rise since the last look. | Open the Errors tab: it lists each distinct error with its count and first and last time. Read the newest first. |
| short sends `id 16` | Socket send operations which resulted in less than the packet length being sent. Times the operating system sent fewer bytes than the packet's length. | 0. | Any rise: the socket send path is under pressure. | Check the socket send buffer size and NIC or kernel send errors on this host. |
| free fails `id 17` | Attempts to free log buffers no longer required by the driver which are still held by clients. Times the driver tried to free a log buffer a client still had mapped. | 0 or very low. | A rise that does not stop: clients keep resources the driver wants back. | Find clients that hold on to closed publications or images (see the client heartbeats on the Counters tab). |
| sender flow control limits `id 18` | The times a sender has entered the state of being back-pressured when it could have sent faster. Back-pressure events: times the sender reached the limit flow control gave it while it could have sent more. | 0, or flat on a stream whose receivers keep up. | A rise: receivers are not consuming or acknowledging fast enough for the sender. | Open the Streams tab and look at the slowest subscriber and the publisher's headroom; see the per-stream 'snd-bpe' counter for which stream. |
| unblocked publications `id 19` | The times a publication has been unblocked after a client failed to complete an offer within a timeout. Times the driver forced a publication forward because a client started an offer and did not finish it in time. | 0. | Any rise: a publishing client stalled or died in the middle of an offer. | Find the publishing client that stalled around the time of the rise; the timeout is aeron.publication.unblock.timeout. |
| unblocked commands `id 20` | The times a command has been unblocked after a client failed to complete an offer within a timeout. Times the driver skipped a client command whose write to the command buffer was never completed. | 0. | Any rise: a client stalled or died while sending a command to the driver. | Find the client that stalled around the time of the rise; check the Errors tab. |
| possible TTL asymmetry `id 21` | The times the channel endpoint detected a possible TTL asymmetry between its config and new connection. Times a new connection's TTL looked different from this endpoint's configured TTL. | 0. | Any rise: peers on a multicast channel are configured with different TTLs. | Compare the ttl in the channel URIs on both ends. |
| controllable idle strategy `id 22` | The status of the ControllableIdleStrategy if configured. The status of the driver's controllable idle strategy, if one is configured; it is a code Aeron's source does not decode here. | Whatever you set it to; 0 when no controllable idle strategy is configured. | A value you did not set. | Check which idle strategy the driver was started with (aeron.threading.mode and the idle strategy properties). |
| loss gap fills `id 23` | The times a loss gap has been filled when NAKs have been disabled. Times a receiver filled a gap with padding instead of asking for a retransmit, because NAKs are disabled for the channel. | 0 unless NAKs are disabled on purpose. | Any rise: data in those gaps was dropped on purpose and never delivered. | Check the channel's loss handling (unicast NAK disabled, or a multicast loss generator) and the Loss tab. |
| client timeouts `id 24` | The Aeron clients that have timed out without a graceful close. Clients the driver dropped because their heartbeat stopped for longer than the client liveness timeout. | 0. | Any rise: a client process died, hung or was starved of CPU long enough to miss its heartbeats. | Find the client by its owner id on the Counters tab (its 'client-heartbeat' counter is gone once it times out); the timeout is aeron.client.liveness.timeout (see the Driver tab). |
| resolution changes `id 25` | The times a connection endpoint has been re-resolved resulting in a change. Times a hostname in a channel resolved to a different address than before. | 0, or rare when addresses move on purpose. | A rise that was not planned: DNS answers are changing under the driver. | Check the name service for the endpoints involved. |
| conductor max cycle time `id 26` | The maximum time spent by the conductor between work cycles. The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible. | Far below the threshold, whose property is aeron.driver.&lt;agent&gt;.cycle.threshold (conductor, sender or receiver). | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| conductor cycle threshold exceeded `id 27` | The number of times the cycle time threshold has been exceeded by the conductor in its work cycle. How many work cycles ran longer than the threshold configured for this agent. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| sender max cycle time `id 28` | The maximum time spent by the sender between work cycles. The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible. | Far below the threshold, whose property is aeron.driver.&lt;agent&gt;.cycle.threshold (conductor, sender or receiver). | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| sender cycle threshold exceeded `id 29` | The number of times the cycle time threshold has been exceeded by the sender in its work cycle. How many work cycles ran longer than the threshold configured for this agent. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| receiver max cycle time `id 30` | The maximum time spent by the receiver between work cycles. The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible. | Far below the threshold, whose property is aeron.driver.&lt;agent&gt;.cycle.threshold (conductor, sender or receiver). | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| receiver cycle threshold exceeded `id 31` | The number of times the cycle time threshold has been exceeded by the receiver in its work cycle. How many work cycles ran longer than the threshold configured for this agent. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| name resolver max time `id 32` | The maximum time spent by the NameResolver in one of its operations. The longest a single name resolution took, in nanoseconds. | Small: resolution is normally quick. | Large: a lookup blocked the thread that asked for it. | Check the DNS or name service the driver uses, and the 'exceeded' counter beside it. |
| name resolver threshold exceeded `id 33` | The number of times the time threshold has been exceeded by the NameResolver. How many name resolutions took longer than the configured threshold. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with a slow DNS or name service; see 'name resolver max time'. |
| Aeron version `id 34` | The version of the media driver. The driver's version, composed as major &lt;&lt; 16 \| minor &lt;&lt; 8 \| patch; the decoded version is shown beside the value. | The version you deployed. | A version that differs from this tool's (the Driver tab and the health line say so). | Check that driver, clients and this tool are one release; counters of a newer driver may be shown as unknown. |
| bytes currently mapped `id 35` | The total number of bytes currently mapped in log buffers, the CnC file, and loss report. Memory the driver has mapped for log buffers, the CnC file and the loss report right now. | Grows with the number of publications and images, and falls when they close. | Grows without bound, or approaches the limit of the memory filesystem (for example /dev/shm). | Check for publications and images that never close on the Streams tab, and free space on the filesystem holding the aeron directory. |
| retransmitted bytes `id 36` | The minimum bound on the number of bytes re-transmitted as a result of NAKs. A lower bound on the bytes sent again after NAKs. | 0 or very low. | A steady rise: a receiver keeps losing data. | Read it with 'Retransmits sent' and 'NAKs received'; compare with 'Bytes sent' to see the share of traffic that is repair. |
| retransmit overflow `id 37` | The number of times that the retransmit pool has been overflowed. Times a retransmit could not be queued because the sender's retransmit pool was full. | 0. | Any rise: more retransmits were wanted than the sender can handle at once. | Look for heavy loss on the path (NAKs received, Loss tab); repair of that loss is being refused. |
| error frames received `id 38` | The number of error frames received by this driver. Error frames this driver received from a peer. | 0. | Any rise: a peer is rejecting this driver's traffic. | Read the error log on this host and on the peer at the same time. |
| error frames sent `id 39` | The number of error frames sent by this driver. Error frames this driver sent to a peer. | 0. | Any rise: this driver is rejecting a peer's traffic. | Read this host's error log for the reason and the peer's endpoint. |
| publications revoked `id 40` | The number of publications that have been revoked. Publications that were revoked. | 0 unless revoking is part of your operation. | Any rise you did not cause. | Find which client revoked the publication; the Errors tab may say. |
| publication images revoked `id 41` | The number of publication images that have been revoked. Images on this host that were revoked after their publication was revoked. | 0 unless revoking is part of your operation. | Any rise you did not cause. | Read it with 'publications revoked' on the publishing host. |
| images rejected `id 42` | The number of images that have been rejected. Images a subscriber rejected. | 0 unless rejecting is part of your operation. | Any rise you did not cause. | Check the subscribing clients and the error log on both hosts. |
| control protocol version `id 43` | The control protocol between clients and media driver (since 1.49.0). The version of the protocol clients use to talk to this driver. | The version of the clients you deployed. | A version your clients do not support. | Check that clients and driver are one release. |
| status messages rejected `id 44` | Status messages that are rejected while being outside the send window, i.e. being behind or ahead of the snd-pos by more than one term (since 1.51.0). Status messages the sender ignored because they were more than one term behind or ahead of its sender position. | 0. | Any rise: a receiver is sending status messages for a different or confused position. | Check the receivers of the stream and the sender position on the Streams tab; read the error logs on both ends. |
| native resource agent proxy fails `id 45` | Failed offers to the native resource agent proxy (since 1.51.0). Times the driver could not hand a command to its native resource agent because its queue was full. | 0. | Any rise: that agent is not draining its queue. | Check the driver's other agent cycle times for a stall. |

### Media driver counters

| Counter | What it counts, and what the value means | Normal | Worrying | Check next |
|---|---|---|---|---|
| pub-lmt `type 1` | The limit as a position in bytes applied to publishers on a session-channel-stream tuple. Publishers will experience back pressure when this position is passed as a means of flow control. A position the producer may not pass yet. Flow control moves it forward as consumers advance. | Ahead of the position it limits, by up to the flow-control window. | Equal to the position it limits: no room is left and the producer sees back pressure. | Find the consumer holding it back: for IPC the slowest subscriber, for a network stream the receivers' status messages and the sender's position. |
| snd-pos `type 2` | The position the Sender has reached for sending data to the media on a session-channel-stream tuple. A byte position in the stream's log: how far along the stream its owner has got. It only rises. | Rises while the stream carries data; the gaps to the stream's other positions stay small and steady. | Flat while pub-pos advances: the sender is not sending (a stalled sender agent or a closed snd-lmt). A gap pub-pos minus snd-pos is the sender backlog. | Read pub-pos, snd-pos and snd-lmt together: if snd-pos has reached snd-lmt flow control is holding the sender; if not, check the sender's cycle time. |
| rcv-hwm `type 3` | The highest position the Receiver has observed on a session-channel-stream tuple while rebuilding the stream. It is possible the stream is not complete to this point if the stream has experienced loss. A byte position in the stream's log: how far along the stream its owner has got. It only rises. | Equal to rcv-pos, or just ahead of it while packets are in flight. | Well ahead of rcv-pos: the receiver has seen data past a gap and is waiting for the missing part (loss). | Open the Loss tab for this stream and source; read 'NAKs sent' and the sender's 'Retransmits sent'; check the network path and the socket receive buffer. |
| sub-pos `type 4` | The position an individual Subscriber has reached on a session-channel-stream tuple. It is possible to have multiple Subscribers on the same machine tracked by a MediaDriver. How far one subscriber has consumed the stream; each subscription has its own counter. | Rises while the stream carries data; the gaps to the stream's other positions stay small and steady. | Far behind pub-pos (IPC) or rcv-hwm (network): a slow consumer that holds the stream's limit back. | The related list gives the lag to the stream's head (pub-pos for IPC, rcv-hwm for a network image) and names the slowest subscriber; find that client by its owner id and check what it is doing (slow handler, paused thread, full downstream). |
| rcv-pos `type 5` | The highest position the Receiver has rebuilt up to on a session-channel-stream tuple while rebuilding the stream. The stream is complete up to this point. A byte position in the stream's log: how far along the stream its owner has got. It only rises. | Rises while the stream carries data; the gaps to the stream's other positions stay small and steady. | Stuck below rcv-hwm: a gap is not being repaired. | Open the Loss tab and check NAKs and retransmits; a gap that is never filled can end in an image timing out. |
| snd-channel `type 6` | The status of a send-channel-endpoint represented as a counter value. The status of a channel endpoint: 0 INITIALIZING, 1 ACTIVE, 2 CLOSING, -1 ERRORED. | ACTIVE. | ERRORED (the error log has the reason), or INITIALIZING that never ends. | Read the Errors tab for the reason, then the channel URI (endpoint, interface) in the related stream. |
| rcv-channel `type 7` | The status of a receive-channel-endpoint represented as a counter value. The status of a channel endpoint: 0 INITIALIZING, 1 ACTIVE, 2 CLOSING, -1 ERRORED. | ACTIVE. | ERRORED (the error log has the reason), or INITIALIZING that never ends. | Read the Errors tab for the reason, then the channel URI (endpoint, interface) in the related stream. |
| snd-lmt `type 9` | The position the Sender can immediately send up-to on a session-channel-stream tuple. How far the sender may send now; flow control sets it from the receivers' status messages. | Ahead of snd-pos by up to the receiver window. | Equal to snd-pos: the sender is held by flow control and publishers will see back pressure. | Check the receivers: their status messages and sub-pos; read 'Sender flow control limits' and 'snd-bpe' for how often it happens. |
| per-image indicator `type 10` | A counter per Image indicating presence of the congestion control. One exists per image while the image's congestion control exists; its value is not a measurement. | Present while the thing it indicates exists. | Absent when the thing it indicates should exist. | Use its key to see which image (registration id, session, stream, channel) exists on this host. |
| client-heartbeat `type 11` | A counter for tracking the last heartbeat of an entity with a given registration id. For a client: the time of its last heartbeat to the driver, in milliseconds since the epoch. The key is the client's id, which other counters carry as their owner id. | Within a fraction of the client liveness timeout of the time of the read. | An age that approaches the client liveness timeout (shown on the Driver tab): past it the driver drops the client and what it owns. | Use the client id to list the counters it owns (the related list); if the heartbeat is old, check the client process (hung, paused or starved of CPU). |
| pub-pos `type 12` | The position in bytes a publication has reached appending to the log. Not a real-time value like the others: the conductor updates it for monitoring. A byte position in the stream's log: how far along the stream its owner has got. It only rises. | Rises while the stream carries data; the gaps to the stream's other positions stay small and steady. | Flat while the application says it is publishing, or a limit (pub-lmt) it has caught up with: the publisher is back-pressured. | Read pub-pos against pub-lmt for headroom and against the sub-pos or snd-pos below it for backlog (the related list computes both). |
| snd-bpe `type 13` | Count of back-pressure events (BPE)s a sender has experienced on a stream. A running total since the counter was created; its rate matters more than its size. | 0, or flat on a stream whose receivers keep up. | A rise: the receivers of this stream do not keep up with the sender. | See the stream's rcv and sub positions on the receiving host; read the system counter 'sender flow control limits' for the driver-wide count. |
| local socket address `type 14` | The status of a bind address and port for the local end of a channel. When the value is ACTIVE the key and label hold the socket address and port that is bound. The status of a channel endpoint: 0 INITIALIZING, 1 ACTIVE, 2 CLOSING, -1 ERRORED. | ACTIVE. | ERRORED (the error log has the reason), or INITIALIZING that never ends. | Read the Errors tab for the reason, then the channel URI (endpoint, interface) in the related stream. |
| resolver neighbors `type 15` | Count of media driver neighbors for name resolution. A current number that goes up and down as things start and stop. | What you expect to be running right now. | Zero when something should be running, or a number that only grows. | Compare it with what is deployed; a number that only grows points at something that never closes. |
| resolver cache entries `type 16` | Count of entries in the name resolver cache. A current number that goes up and down as things start and stop. | What you expect to be running right now. | Zero when something should be running, or a number that only grows. | Compare it with what is deployed; a number that only grows points at something that never closes. |
| fc-receivers `type 17` | Count of number of active receivers for flow control strategy. A current number that goes up and down as things start and stop. | The number of receivers you expect for the stream. | Fewer than expected: a receiver was dropped or never joined; more than expected: an unknown receiver is attached. | Compare with the receivers deployed; a missing receiver may have timed out (see 'status messages' and image liveness). |
| mdc-num-dest `type 18` | Count of number of destinations for multi-destination cast channels. A current number that goes up and down as things start and stop. | The number of destinations you configured or added. | Zero when something should be running, or a number that only grows. | Compare with the destinations you expect; a lower number means a destination was removed or never resolved. |
| snd-naks-received `type 19` | The number of NAK messages received by the Sender. A running total since the counter was created; its rate matters more than its size. | 0 or very low. | A steady rise: receivers of this stream are missing data. | Check the receivers' rcv-hwm against rcv-pos, the system counter 'retransmits sent', and the network path. |
| rcv-naks-sent `type 20` | The number of NAK messages sent by the Receiver. A running total since the counter was created; its rate matters more than its size. | 0 or very low. | A steady rise: this stream is losing packets on the way in. | Open the Loss tab for the stream and source; check the NIC, switch and socket receive buffer. |
| resolver bootstrap neighbor `type 21` | Counter for each bootstrap neighbors used for driver name resolution. Its presence is the information; the value is not a measurement. | Present while the thing it indicates exists. | Absent when the thing it indicates should exist. | Read its label and the related list; it carries no value of its own. |

### Archive counters

| Counter | What it counts, and what the value means | Normal | Worrying | Check next |
|---|---|---|---|---|
| rec-pos `type 100` | The position a recording has reached when being archived. How many bytes of the stream the archive has recorded into the recording. The key holds the recording id, the session id of the recorded stream and the archive id. | Close behind the recorded stream's position and rising with it. | Flat while the stream advances, or a lag to the stream that keeps growing: the recorder is not keeping up or has stopped. | The related list gives the recorded stream, the recording and the lag; then check the archive's recorder max write time, its error count and the free space on the archive volume (Archive dir tab). |
| archive errors `type 101` | The type id of the counter used for keeping track of the number of errors that have occurred. A count of errors the component has recorded; each one is also in the component's error log. | 0. | Any rise since the last look. | The archive logs its errors in its own error log (mark file), not the driver's: read it with the archive's tooling, newest first; the key's archive id says which archive. |
| archive control sessions `type 102` | The count of concurrent control sessions. A current number that goes up and down as things start and stop. | The number of archive clients you expect to be connected. | Zero when something should be running, or a number that only grows. | List the clients with the 'control-session' counters of the same archive id. |
| archive max cycle time `type 103` | The max duty cycle time of an archive agent. The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible. | Far below the archive's cycle threshold. | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| archive cycle threshold exceeded `type 104` | The count of cycle time threshold exceeded of an archive agent. How many work cycles ran longer than the threshold configured for this agent. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| recorder max write time `type 105` | The max time it took the recorder to write a block of data to the storage. The longest a single write of a block of data to the archive's storage took. | Small and steady for the storage in use. | A spike: the storage was slow or stalled, so recording can fall behind (rec-pos lag). | Check the archive volume's latency and free space (Archive dir tab) and the rec-pos lag. |
| recorder total write bytes `type 106` | The total number of bytes written by the recorder to the storage. A running total since the counter was created; its rate matters more than its size. | Flat, or rising in step with the traffic or work it counts. | A rate that climbs, or stays above what the load explains. | Use its per-second change as the recording write rate; compare with the volume's capacity and time until full on the Archive dir tab. |
| recorder total write time `type 107` | The total time the recorder spent writing data to the storage. A running total since the counter was created; its rate matters more than its size. | Flat, or rising in step with the traffic or work it counts. | A rate that climbs, or stays above what the load explains. | Divide its change by the change of 'recorder total write bytes' for the time per byte; a rise means the storage is slowing. |
| replayer max read time `type 108` | The max time it took the replayer to read a block from the storage. The longest a single read of a block of data from the archive's storage took. | Small and steady for the storage in use. | A spike: the storage was slow or stalled, so replays can lag. | Check the archive volume's latency; compare with the number of replay sessions. |
| replayer total read bytes `type 109` | The total number of bytes read by the replayer from the storage. A running total since the counter was created; its rate matters more than its size. | Flat, or rising in step with the traffic or work it counts. | A rate that climbs, or stays above what the load explains. | Mark the view (m) or run with --watch to see its rate over a known time before concluding anything. |
| replayer total read time `type 110` | The total time the replayer spent reading data from the storage. A running total since the counter was created; its rate matters more than its size. | Flat, or rising in step with the traffic or work it counts. | A rate that climbs, or stays above what the load explains. | Mark the view (m) or run with --watch to see its rate over a known time before concluding anything. |
| recording sessions `type 111` | The count of active recording sessions. A current number that goes up and down as things start and stop. | The number of streams you expect the archive to be recording. | Fewer than expected: a recording stopped; check the rec-pos counters. | Compare with the rec-pos counters of the same archive id and the Recordings tab. |
| replay sessions `type 112` | The count of active replay sessions. A current number that goes up and down as things start and stop. | The number of replays you expect to be running. | Zero when something should be running, or a number that only grows. | Compare with the replays your clients should have open. |
| control-session `type 113` | Tracking Archive clients: the value is the control session id, the label holds the client's details (since 1.49.0). One per client connected to the archive; the value is its control session id and the key holds the archive id and the same control session id. | One per connected archive client. | One for a client that has gone away, or none for a client that should be connected. | Match the label's client details to the process; the archive's control sessions counter gives the total. |
| persistent subscription state `type 114` | The state of a PersistentSubscription; the label holds the replay and live stream ids and channels. The current state, stored as a code. The decoded name is shown beside the value. | LIVE once it has caught up with the live stream; REPLAY while it catches up. | FAILED, or a state that is not LIVE or REPLAY for long (an AWAIT state that does not move). | A persistent subscription replays from an archive and then joins the live stream: check that the archive is reachable (control sessions), the recording exists, and the channels in the label. |
| persistent subscription join difference `type 115` | The join difference of a PersistentSubscription. Aeron names it the join difference of a persistent subscription; its source gives no unit or formula for the value. | Aeron 1.54.3 does not say. | Aeron 1.54.3 does not say. | Read it with the persistent subscription's state and its live joined and left counts. |
| persistent subscription live left `type 116` | The number of times a PersistentSubscription has left the live stream. A running total since the counter was created; its rate matters more than its size. | 0, or flat. | A rise: the subscription keeps falling behind the live stream and going back to replay. | Check that the consumer keeps up with the live stream (sub-pos lag) and the archive's replay capacity. |
| persistent subscription live joined `type 117` | The number of times a PersistentSubscription has joined the live stream. A running total since the counter was created; its rate matters more than its size. | 1 per start; flat afterwards. | A count that keeps rising together with 'live left'. | Read it with 'live left'; repeated joins mean the subscription keeps losing the live stream. |

### Cluster counters

| Counter | What it counts, and what the value means | Normal | Worrying | Check next |
|---|---|---|---|---|
| consensus module state `type 200` | The consensus module state. The current state, stored as a code. The decoded name is shown beside the value. | ACTIVE. | INIT that does not end, SUSPENDED you did not ask for, QUITTING or TERMINATING. | Check the cluster's control toggle and election state, and the consensus module's error count. |
| cluster node role `type 201` | The cluster node role. The current state, stored as a code. The decoded name is shown beside the value. | LEADER on exactly one member, FOLLOWER on the others. | CANDIDATE that does not end, or two members that both say LEADER. | Read the election state and election count; a member that keeps changing role points at an unstable leader or network between members. |
| cluster control toggle `type 202` | The control toggle: how an operator asks the cluster for suspend, resume, snapshot, shutdown or abort. The current state, stored as a code. The decoded name is shown beside the value. | NEUTRAL: ready to accept a new action. | SUSPEND or SHUTDOWN or ABORT that stays set: an operator asked for it. | Check who issued the action (ClusterTool) and the consensus module's state. |
| cluster commit-pos `type 203` | The commit position. The log position the cluster has committed. It only rises; followers and the services track it. | Rises while clients send; the same on every member within a short delay. | Flat while clients are sending, or a member far behind the others. | Compare the value across members and with the clustered service's position; check the election state and the leader's log recording (rec-pos). |
| cluster recovery state `type 204` | The recovery state for the cluster. Its key holds what the services load on start: the snapshot's leadership term id, log position and timestamp, the cluster id and each service's snapshot recording id. The value is not a measurement. | Present while the thing it indicates exists. | Absent when the thing it indicates should exist. | The related list links the snapshot recordings; use them to check the snapshots exist in the archive (Recordings tab). |
| cluster snapshots `type 205` | The count of snapshots taken. A running total since the counter was created; its rate matters more than its size. | Rises by one for each snapshot you took or scheduled. | A rate that climbs, or stays above what the load explains. | A snapshot that never happens leaves recovery long: check the control toggle and the snapshot duration counters. |
| cluster election state `type 207` | The election state counter. The current state, stored as a code. The decoded name is shown beside the value. | CLOSED once a leader is established. | Any state other than CLOSED for long, or a state that keeps changing. | Read the election count, node role and the members' commit positions; a stuck election usually means too few members reachable or logs that cannot be reconciled. |
| backup state `type 208` | The backup state. The current state, stored as a code. The decoded name is shown beside the value. | BACKING_UP between queries. | RESET_BACKUP that keeps recurring, or CLOSED when it should run. | Check the backup's error count and its query deadline. |
| backup live log position `type 209` | The live log position of the backup. How far the backup has recorded the cluster's live log. | Rises while the stream carries data; the gaps to the stream's other positions stay small and steady. | Flat while the cluster commit position advances: the backup is not keeping up. | Compare with the cluster's commit position. |
| backup query deadline `type 210` | The next query deadline of the backup. A time, in milliseconds since the Unix epoch. | Recent: close to the time of the read. | A deadline far in the past: the backup is not making its queries. | Check the backup's state and error count. |
| backup errors `type 211` | The number of errors that have occurred in the backup. A count of errors the component has recorded; each one is also in the component's error log. | 0. | Any rise since the last look. | Read the error log of the component that owns the counter (the Errors tab shows the driver's), newest entry first. |
| consensus module errors `type 212` | The consensus module error count. A count of errors the component has recorded; each one is also in the component's error log. | 0. | Any rise since the last look. | Read the error log of the component that owns the counter (the Errors tab shows the driver's), newest entry first. |
| cluster client timeouts `type 213` | The number of cluster clients which have been timed out. A running total since the counter was created; its rate matters more than its size. | 0. | Any rise: a cluster client stopped talking to the cluster long enough to be dropped. | Find the client process; check its connection to the leader and its keep-alives. |
| cluster invalid requests `type 214` | The number of invalid requests which the cluster has received. A running total since the counter was created; its rate matters more than its size. | 0. | Any rise: a client sends requests the cluster rejects. | Check the consensus module's error log for the rejected requests. |
| clustered service errors `type 215` | The clustered service error count. A count of errors the component has recorded; each one is also in the component's error log. | 0. | Any rise since the last look. | Read the error log of the component that owns the counter (the Errors tab shows the driver's), newest entry first. |
| consensus module max cycle time `type 216` | The max duty cycle time of the consensus module. The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible. | Well below the threshold set for the matching 'exceeded' counter. | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| consensus module cycle threshold exceeded `type 217` | The count of cycle time threshold exceeded of the consensus module. How many work cycles ran longer than the threshold configured for this agent. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| service max cycle time `type 218` | The max duty cycle time of the service container. The longest time seen, in nanoseconds. It is a maximum, so one stall stays visible. | Well below the threshold set for the matching 'exceeded' counter. | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| service cycle threshold exceeded `type 219` | The count of cycle time threshold exceeded of the service container. How many work cycles ran longer than the threshold configured for this agent. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| standby snapshots received `type 232` | The count of standby snapshots received. A running total since the counter was created; its rate matters more than its size. | Flat, or rising in step with the traffic or work it counts. | A rate that climbs, or stays above what the load explains. | Mark the view (m) or run with --watch to see its rate over a known time before concluding anything. |
| node control toggle `type 233` | The counter used for handling node specific operations. The current state, stored as a code. The decoded name is shown beside the value. | NEUTRAL: ready to accept a new action. | An action that stays set. | Check who issued it (ClusterTool) and the consensus module's state. |
| snapshot max duration `type 234` | The maximum total snapshot duration. The longest a snapshot of the whole cluster took, in nanoseconds (the counter's label says 'in ns'). | Well below the threshold set for the matching 'exceeded' counter. | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| snapshot duration threshold exceeded `type 235` | The count of times the total snapshot duration has exceeded the threshold. How many snapshots took longer than the configured threshold. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Check the services' own snapshot durations and the archive's write times. |
| service snapshot max duration `type 236` | The maximum snapshot duration for a given clustered service. The longest a snapshot of this clustered service took, in nanoseconds. | Well below the threshold set for the matching 'exceeded' counter. | At or above that threshold, or far above its usual size after a pause. | The agent's thread was held up: look for CPU contention, a blocking call or a pause on that thread, and see the matching 'exceeded' counter for how often. |
| service snapshot threshold exceeded `type 237` | The count of times the snapshot duration of a given clustered service has exceeded the threshold. How many snapshots of this service took longer than the configured threshold. | 0, or flat. | Rising: each increment is one stall longer than the threshold. | Line up the times it rises with other symptoms (loss, NAKs, client timeouts); the max counter beside it gives the size of the worst stall. |
| cluster election count `type 238` | The number of elections that have occurred. A running total since the counter was created; its rate matters more than its size. | 1 per start; flat afterwards. | A count that keeps rising: leadership is unstable. | Check the network between members, member pauses (cycle times) and the leader's logs at the times of the rise. |
| leadership term id `type 239` | The cluster leadership term id. The id of the current leadership term; it rises with each election. | The same on every member. | Members that disagree, or a term that keeps rising. | Compare across members with the election count. |
| backup snapshots retrieved `type 240` | The number of snapshots downloaded by the backup. A running total since the counter was created; its rate matters more than its size. | Flat, or rising in step with the traffic or work it counts. | A rate that climbs, or stays above what the load explains. | Mark the view (m) or run with --watch to see its rate over a known time before concluding anything. |
| cluster-session `type 241` | Tracking Cluster clients (since 1.49.0). One per cluster client session; the value is the cluster session id, and the key holds the cluster id and the same session id. | One per connected cluster client. | One for a client that has gone away. | Match the label's session details to the client process; compare with 'cluster client timeouts'. |

### Counters whose value is a state

| Counter | Value, state |
|---|---|
| snd-channel `type 6` | 0 `INITIALIZING`, 1 `ACTIVE`, 2 `CLOSING`, -1 `ERRORED` |
| rcv-channel `type 7` | 0 `INITIALIZING`, 1 `ACTIVE`, 2 `CLOSING`, -1 `ERRORED` |
| local socket address `type 14` | 0 `INITIALIZING`, 1 `ACTIVE`, 2 `CLOSING`, -1 `ERRORED` |
| persistent subscription state `type 114` | 0 `AWAIT_ARCHIVE_CONNECTION`, 1 `SEND_LIST_RECORDING_REQUEST`, 2 `AWAIT_LIST_RECORDING_RESPONSE`, 3 `SEND_REPLAY_REQUEST`, 4 `AWAIT_REPLAY_RESPONSE`, 5 `ADD_REPLAY_SUBSCRIPTION`, 6 `AWAIT_REPLAY_SUBSCRIPTION`, 7 `AWAIT_REPLAY_CHANNEL_ENDPOINT`, 8 `ADD_REQUEST_PUBLICATION`, 9 `AWAIT_REQUEST_PUBLICATION`, 10 `SEND_REPLAY_TOKEN_REQUEST`, 11 `AWAIT_REPLAY_TOKEN`, 12 `REPLAY`, 13 `ATTEMPT_SWITCH`, 14 `ADD_LIVE_SUBSCRIPTION`, 15 `AWAIT_LIVE`, 16 `LIVE`, 17 `FAILED` |
| consensus module state `type 200` | 0 `INIT`, 1 `ACTIVE`, 2 `SUSPENDED`, 3 `SNAPSHOT`, 4 `QUITTING`, 5 `TERMINATING`, 6 `CLOSED` |
| cluster node role `type 201` | 0 `FOLLOWER`, 1 `CANDIDATE`, 2 `LEADER` |
| cluster control toggle `type 202` | 0 `INACTIVE`, 1 `NEUTRAL`, 2 `SUSPEND`, 3 `RESUME`, 4 `SNAPSHOT`, 5 `SHUTDOWN`, 6 `ABORT`, 7 `STANDBY_SNAPSHOT` |
| cluster election state `type 207` | 0 `INIT`, 1 `CANVASS`, 2 `NOMINATE`, 3 `CANDIDATE_BALLOT`, 4 `FOLLOWER_BALLOT`, 5 `LEADER_LOG_REPLICATION`, 6 `LEADER_REPLAY`, 7 `LEADER_INIT`, 8 `LEADER_READY`, 9 `FOLLOWER_LOG_REPLICATION`, 10 `FOLLOWER_REPLAY`, 11 `FOLLOWER_CATCHUP_INIT`, 12 `FOLLOWER_CATCHUP_AWAIT`, 13 `FOLLOWER_CATCHUP`, 14 `FOLLOWER_LOG_INIT`, 15 `FOLLOWER_LOG_AWAIT`, 16 `FOLLOWER_READY`, 17 `CLOSED` |
| backup state `type 208` | 0 `BACKUP_QUERY`, 1 `SNAPSHOT_RETRIEVE`, 2 `LIVE_LOG_RECORD`, 3 `LIVE_LOG_REPLAY`, 4 `UPDATE_RECORDING_LOG`, 5 `BACKING_UP`, 6 `RESET_BACKUP`, 7 `CLOSED` |
| node control toggle `type 233` | 0 `INACTIVE`, 1 `NEUTRAL`, 2 `REPLICATE_STANDBY_SNAPSHOT`, 3 `VALIDATE_RECORDING_LOG` |

### What each key holds

| Counter | Key |
|---|---|
| pub-lmt `type 1` | registration id, session id, stream id, channel |
| snd-pos `type 2` | registration id, session id, stream id, channel |
| rcv-hwm `type 3` | registration id, session id, stream id, channel |
| sub-pos `type 4` | registration id, session id, stream id, channel |
| rcv-pos `type 5` | registration id, session id, stream id, channel |
| snd-channel `type 6` | channel |
| rcv-channel `type 7` | channel |
| snd-lmt `type 9` | registration id, session id, stream id, channel |
| per-image indicator `type 10` | registration id, session id, stream id, channel |
| client-heartbeat `type 11` | client registration id |
| pub-pos `type 12` | registration id, session id, stream id, channel |
| snd-bpe `type 13` | registration id, session id, stream id, channel |
| local socket address `type 14` | channel status counter id, local socket address |
| resolver neighbors `type 15` | not stated in the source |
| resolver cache entries `type 16` | not stated in the source |
| fc-receivers `type 17` | registration id, session id, stream id, channel |
| mdc-num-dest `type 18` | channel |
| snd-naks-received `type 19` | registration id, session id, stream id, channel |
| rcv-naks-sent `type 20` | registration id, session id, stream id, channel |
| resolver bootstrap neighbor `type 21` | not stated in the source |
| rec-pos `type 100` | recording id, session id, source identity, archive id |
| archive errors `type 101` | archive id |
| archive control sessions `type 102` | archive id |
| archive max cycle time `type 103` | archive id |
| archive cycle threshold exceeded `type 104` | archive id |
| recorder max write time `type 105` | archive id |
| recorder total write bytes `type 106` | archive id |
| recorder total write time `type 107` | archive id |
| replayer max read time `type 108` | archive id |
| replayer total read bytes `type 109` | archive id |
| replayer total read time `type 110` | archive id |
| recording sessions `type 111` | archive id |
| replay sessions `type 112` | archive id |
| control-session `type 113` | archive id, control session id |
| persistent subscription state `type 114` | no key |
| persistent subscription join difference `type 115` | no key |
| persistent subscription live left `type 116` | no key |
| persistent subscription live joined `type 117` | no key |
| consensus module state `type 200` | cluster id |
| cluster node role `type 201` | cluster id |
| cluster control toggle `type 202` | cluster id |
| cluster commit-pos `type 203` | cluster id |
| cluster recovery state `type 204` | leadership term id, log position, timestamp, cluster id, service snapshot recording ids |
| cluster snapshots `type 205` | cluster id |
| cluster election state `type 207` | cluster id |
| backup state `type 208` | cluster id |
| backup live log position `type 209` | cluster id |
| backup query deadline `type 210` | cluster id |
| backup errors `type 211` | cluster id |
| consensus module errors `type 212` | cluster id |
| cluster client timeouts `type 213` | cluster id |
| cluster invalid requests `type 214` | cluster id |
| clustered service errors `type 215` | cluster id, service id |
| consensus module max cycle time `type 216` | cluster id |
| consensus module cycle threshold exceeded `type 217` | cluster id |
| service max cycle time `type 218` | cluster id, service id |
| service cycle threshold exceeded `type 219` | cluster id, service id |
| standby snapshots received `type 232` | cluster id |
| node control toggle `type 233` | cluster id |
| snapshot max duration `type 234` | cluster id |
| snapshot duration threshold exceeded `type 235` | cluster id |
| service snapshot max duration `type 236` | cluster id, service id |
| service snapshot threshold exceeded `type 237` | cluster id, service id |
| cluster election count `type 238` | cluster id |
| leadership term id `type 239` | cluster id |
| backup snapshots retrieved `type 240` | cluster id |
| cluster-session `type 241` | cluster id, cluster session id |

### Listed only

`AeronCounters.java` lists these type ids, and nothing else in Aeron 1.54.3's Java and C sources uses them: a transport, a cluster module or an application that is not in the tree allocates them. The text is the constant's own line, and nothing is said about their values.

| Type id | Constant | Area | Aeron's line |
|---|---|---|---|
| 50 | `EF_VI_PORT_INFO` | transport | AeronCounters.java gives only the constant's name, no description. |
| 51 | `EF_VI_TRANSPORT` | transport | AeronCounters.java gives only the constant's name, no description. |
| 52 | `EF_VI_TX_NOBUFS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 53 | `EF_VI_TX_EAGAIN` | transport | AeronCounters.java gives only the constant's name, no description. |
| 54 | `EF_VI_TX_ERROR` | transport | AeronCounters.java gives only the constant's name, no description. |
| 55 | `EF_VI_RX_DISCARD` | transport | AeronCounters.java gives only the constant's name, no description. |
| 56 | `EF_VI_RX_INVALID` | transport | AeronCounters.java gives only the constant's name, no description. |
| 57 | `EF_VI_RX_PKTS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 58 | `EF_VI_RX_BYTES` | transport | AeronCounters.java gives only the constant's name, no description. |
| 59 | `EF_VI_TX_PKTS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 60 | `EF_VI_TX_BYTES` | transport | AeronCounters.java gives only the constant's name, no description. |
| 61 | `VMA_TRANSPORTS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 62 | `VMA_RX_ZERO_COPY_BYTES` | transport | AeronCounters.java gives only the constant's name, no description. |
| 63 | `VMA_RX_DATA_COPY_BYTES` | transport | AeronCounters.java gives only the constant's name, no description. |
| 65 | `ATS_TRANSPORTS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 66 | `ATS_DISCARDS_NON_ATS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 67 | `ATS_BYTES_ENCRYPTED` | transport | AeronCounters.java gives only the constant's name, no description. |
| 68 | `ATS_BYTES_DECRYPTED` | transport | AeronCounters.java gives only the constant's name, no description. |
| 69 | `ATS_AEAD_ERRORS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 70 | `ATS_RSA_KEY_UNKNOWN` | transport | AeronCounters.java gives only the constant's name, no description. |
| 71 | `ATS_EC_KEY_SIG_ERRORS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 72 | `ATS_UNICAST_RE_KEYINGS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 73 | `ATS_UNICAST_RE_KEYING_RSA_KEY_MISMATCH` | transport | AeronCounters.java gives only the constant's name, no description. |
| 74 | `ATS_DROPPED_SM` | transport | AeronCounters.java gives only the constant's name, no description. |
| 75 | `DPDK_PORT_INFO` | transport | AeronCounters.java gives only the constant's name, no description. |
| 76 | `DPDK_TRANSPORT` | transport | AeronCounters.java gives only the constant's name, no description. |
| 77 | `DPDK_NOBUFS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 78 | `DPDK_TX_EAGAIN` | transport | AeronCounters.java gives only the constant's name, no description. |
| 79 | `DPDK_ERROR` | transport | AeronCounters.java gives only the constant's name, no description. |
| 82 | `DPDK_PKTS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 83 | `DPDK_BYTES` | transport | AeronCounters.java gives only the constant's name, no description. |
| 84 | `DPDK_MISSED_PACKETS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 85 | `DPDK_ARP_MISS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 86 | `DPDK_RX_SENDER_DISCARD` | transport | AeronCounters.java gives only the constant's name, no description. |
| 87 | `DPDK_POLLER` | transport | AeronCounters.java gives only the constant's name, no description. |
| 88 | `DPDK_QUEUE_DROP_COUNT` | transport | AeronCounters.java gives only the constant's name, no description. |
| 89 | `DPDK_CHECKSUM_FAILURE` | transport | AeronCounters.java gives only the constant's name, no description. |
| 90 | `DPDK_FRAGMENTED_PACKETS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 91 | `DPDK_MEMPOOL_AVAILABLE` | transport | AeronCounters.java gives only the constant's name, no description. |
| 92 | `DPDK_EXTENDED_STATS` | transport | AeronCounters.java gives only the constant's name, no description. |
| 93 | `DPDK_RX_UNSUPPORTED_ETHERNET_TYPE` | transport | AeronCounters.java gives only the constant's name, no description. |
| 94 | `DPDK_RX_UNSUPPORTED_PROTOCOL` | transport | AeronCounters.java gives only the constant's name, no description. |
| 95 | `DPDK_RX_RECEIVER_DISCARD` | transport | AeronCounters.java gives only the constant's name, no description. |
| 220 | `CLUSTER_STANDBY_STATE` | cluster | The type id of the counter used for the cluster standby state. |
| 221 | `CLUSTER_STANDBY_ERROR_COUNT` | cluster | Counter type id for the clustered service error count (as AeronCounters.java words it). |
| 222 | `CLUSTER_STANDBY_HEARTBEAT_RESPONSE_COUNT` | cluster | Counter type for responses to heartbeat request from the cluster. |
| 223 | `CLUSTER_STANDBY_CONTROL_TOGGLE` | cluster | Standby control toggle type id. |
| 224 | `TRANSITION_MODULE_STATE` | cluster | The type id of the counter used for transition module state. |
| 226 | `TRANSITION_MODULE_ERROR_COUNT` | cluster | Counter type id for the transition module error count. |
| 227 | `CLUSTER_STANDBY_MAX_CYCLE_TIME` | cluster | The max duty cycle time of the cluster standby. |
| 228 | `CLUSTER_STANDBY_CYCLE_TIME_THRESHOLD_EXCEEDED` | cluster | The count of cycle time threshold exceeded of the cluster standby. |
| 229 | `TRANSITION_MODULE_MAX_CYCLE_TIME` | cluster | The max duty cycle time of the transition module. |
| 230 | `TRANSITION_MODULE_CYCLE_TIME_THRESHOLD_EXCEEDED` | cluster | The count of cycle time threshold exceeded of the transition module. |
| 231 | `CLUSTER_STANDBY_SOURCE_MEMBER_ID` | cluster | Makes visible the member id the cluster standby currently uses as a source for the cluster log. |
| 300 | `SELECTOR_CLIENTS_COUNTER` | application | AeronCounters.java gives only the constant's name, no description. |
| 301 | `SELECTOR_SUBSCRIPTIONS_COUNTER` | application | AeronCounters.java gives only the constant's name, no description. |
| 302 | `SELECTOR_MAX_CYCLE_TIME` | application | AeronCounters.java gives only the constant's name, no description. |
| 303 | `SELECTOR_CYCLE_TIME_THRESHOLD_EXCEEDED` | application | AeronCounters.java gives only the constant's name, no description. |
| 500 | `SEQUENCER_INDEX_COUNTER` | application | Sequencer index. |
| 501 | `SEQUENCER_GROUP_HWM_COUNTER` | application | Application group last message. |
| 502 | `SEQUENCER_SESSION_GREATEST_MESSAGE_ID_COUNTER` | application | Session last message. |
| 503 | `SEQUENCER_SESSION_MESSAGES_COUNTER` | application | Session messages. |
| 504 | `SEQUENCER_SESSION_GREATEST_MESSAGE_TIMESTAMP_COUNTER` | application | Session last message timestamp. |
| 505 | `SEQUENCER_CLIENT_SNAPSHOT_ID_COUNTER` | application | The next snapshot id. |
| 507 | `SEQUENCER_APPLICATION_SEQUENCE_INDEX_COUNTER` | application | Sequence index. |
| 508 | `SEQUENCER_APPLICATION_STATE_COUNTER` | application | Application state. |
| 509 | `SEQUENCER_APPLICATION_ERROR_COUNT` | application | Error count. |
| 510 | `SEQUENCER_APPLICATION_MAX_SERVICE_TIME` | application | Max service time. |
| 511 | `SEQUENCER_APPLICATION_SERVICE_TIME_THRESHOLD_EXCEEDED_COUNT` | application | The number of times the service time threshold was exceeded. |
| 512 | `SEQUENCER_APPLICATION_INTERVAL_SERVICE_TIME` | application | The total service time during the last interval. |
| 513 | `SEQUENCER_APPLICATION_INTERVAL_MAX_SERVICE_TIME` | application | The maximum individual service time during the last interval. |
| 514 | `SEQUENCER_APPLICATION_INTERVAL_TOTAL_INVOCATIONS` | application | The total number of invocations during the last interval. |
| 515 | `SEQUENCER_APPLICATION_SNAPSHOT_LOAD_TIME` | application | The load time, in milliseconds, of a snapshot. |
| 516 | `SEQUENCER_APPLICATION_SNAPSHOT_STORE_TIME` | application | The store time, in milliseconds, of a snapshot. |
| 517 | `SEQUENCER_APPLICATION_TAKE_SNAPSHOT_FAILURES` | application | The number of 'take snapshot' failures. |
| 518 | `SEQUENCER_APPLICATION_TAKE_SNAPSHOT_COUNT` | application | The number of 'take snapshot' instances. |
| 519 | `SEQUENCER_APPLICATION_SESSION_ID` | application | The application service's session with the sequencer. |
| 520 | `SEQUENCER_REPLAY_INDEX_MIN_SEQUENCE_INDEX_COUNTER` | application | The replay index's minimum sequence index. |
| 521 | `SEQUENCER_REPLAY_INDEX_MIN_SEQUENCE_LOG_POSITION_COUNTER` | application | The replay index's minimum log position. |
| 522 | `SEQUENCER_REPLAY_INDEX_MAX_SEQUENCE_INDEX_COUNTER` | application | The replay index's maximum sequence index. |
| 523 | `SEQUENCER_REPLAY_INDEX_MAX_SEQUENCE_LOG_POSITION_COUNTER` | application | The replay index's maximum log position. |
| 524 | `SEQUENCER_REPLAY_INDEX_INITIAL_SEQUENCE_INDEX_COUNTER` | application | The replay index's initial sequence index. |
| 525 | `SEQUENCER_REPLAY_INDEX_INITIAL_SEQUENCE_LOG_POSITION_COUNTER` | application | The replay index's initial log position. |
| 526 | `SEQUENCER_APPLICATION_GREATEST_COMMITTED_MESSAGE_ID_COUNTER` | application | The greatest committed message id that has been communicated by the Sequencer to the Application. |
| 531 | `SEQUENCER_REPLAY_SERVICE_SESSION_COUNT` | application | The number of active replay sessions within the replay service. |
| 535 | `SEQUENCER_REPLAY_SERVICE_INDEXED_TERM_COUNT` | application | The number of terms indexed by the cache for the replay service. |
| 536 | `SEQUENCER_REPLAY_SERVICE_TOTAL_TERM_COUNT` | application | The total number of terms known to the cache in the replay service. |
| 537 | `SEQUENCER_REPLAY_SERVICE_REPLAY_JOB` | application | The replay job. |
| 538 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_STORE_OPERATIONS_COUNTER` | application | The number of active snapshot store operations for the snapshot service. |
| 539 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_LOAD_OPERATIONS_COUNTER` | application | The number of active snapshot load operations for the snapshot service. |
| 540 | `SEQUENCER_SNAPSHOT_SERVICE_REPLICATING_COUNT` | application | The number of active snapshot replication operations for the snapshot service. |
| 541 | `SEQUENCER_APPLICATION_LAST_READ_TIMESTAMP_COUNTER` | application | The log timestamp of the last message processed by the Application. |
| 542 | `SEQUENCER_REPLAY_CLIENT_LOG_REPLAY_SEQUENCE_INDEX` | application | The sequence index read by the log replay client. |
| 543 | `SEQUENCER_REPLAY_SERVICE_STATE` | application | The state of the replay service. |
| 544 | `SEQUENCER_SNAPSHOT_SERVICE_STATE` | application | The state of the snapshot service. |
| 545 | `SEQUENCER_REPLAY_SERVICE_MAX_CYCLE_TIME_COUNTER` | application | The max duty cycle time of the replay-service agent. |
| 546 | `SEQUENCER_REPLAY_SERVICE_CYCLE_TIME_THRESHOLD_EXCEEDED` | application | The count of cycle time threshold exceeded of a replay-service agent. |
| 547 | `SEQUENCER_SNAPSHOT_SERVICE_MAX_CYCLE_TIME_COUNTER` | application | The max duty cycle time of the snapshot-service agent. |
| 548 | `SEQUENCER_SNAPSHOT_SERVICE_CYCLE_TIME_THRESHOLD_EXCEEDED` | application | The count of cycle time threshold exceeded of a snapshot-service agent. |
| 549 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_SESSIONS_COUNTER` | application | The number of currently connected sessions on the snapshot service. |
| 550 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_ADMIN_OPERATIONS_COUNTER` | application | The number of active snapshot admin operations (delete / invalidate / revalidate) for the snapshot service. |
| 551 | `SEQUENCER_SNAPSHOT_SERVICE_QUEUED_OPERATIONS` | application | The number of operations queued but not yet started across all sessions on the snapshot service. |
| 552 | `SEQUENCER_SNAPSHOT_SERVICE_STORE_ERROR_COUNT` | application | The number of terminal store-operation errors on the snapshot service. |
| 553 | `SEQUENCER_SNAPSHOT_SERVICE_LOAD_ERROR_COUNT` | application | The number of terminal load-operation errors on the snapshot service. |
| 554 | `SEQUENCER_SNAPSHOT_SERVICE_LIST_ERROR_COUNT` | application | The number of terminal list-operation errors on the snapshot service. |
| 555 | `SEQUENCER_SNAPSHOT_SERVICE_ADMIN_ERROR_COUNT` | application | The number of terminal admin-operation (delete / invalidate / revalidate) errors on the snapshot service. |
| 556 | `SEQUENCER_SNAPSHOT_SERVICE_STORAGE_MODULE_ERROR_COUNT` | application | The number of storage-module errors surfaced to the snapshot service. |
| 557 | `SEQUENCER_APPLICATION_SNAPSHOT_LAST_STORED_SEQUENCE_INDEX` | application | The sequence index of the last snapshot stored by the application. |
| 558 | `SEQUENCER_APPLICATION_SNAPSHOT_LAST_LOADED_SEQUENCE_INDEX` | application | The sequence index of the last snapshot loaded by the application. |
| 559 | `SEQUENCER_APPLICATION_SNAPSHOT_ACTIVITY_STATE` | application | The application's current snapshot activity state (0 = idle, 1 = storing, 2 = loading). |
| 560 | `SEQUENCER_APPLICATION_SNAPSHOT_LOAD_ERROR_COUNT` | application | The number of snapshot load failures observed by the application. |
| 561 | `SEQUENCER_SNAPSHOT_SERVICE_TOTAL_STORE_OPERATIONS_COUNTER` | application | The total number of snapshot store operations requested on the snapshot service. |
| 562 | `SEQUENCER_SNAPSHOT_SERVICE_TOTAL_LOAD_OPERATIONS_COUNTER` | application | The total number of snapshot load operations requested on the snapshot service. |
| 563 | `SEQUENCER_SNAPSHOT_SERVICE_TOTAL_LIST_OPERATIONS_COUNTER` | application | The total number of snapshot list operations requested on the snapshot service. |
| 564 | `SEQUENCER_SNAPSHOT_SERVICE_TOTAL_FIND_LATEST_OPERATIONS_COUNTER` | application | The total number of snapshot find-latest operations requested on the snapshot service. |
| 565 | `SEQUENCER_SNAPSHOT_SERVICE_TOTAL_ADMIN_OPERATIONS_COUNTER` | application | The total number of snapshot admin operations (delete / invalidate / revalidate) requested on the snapshot service. |
| 566 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_LIST_OPERATIONS_COUNTER` | application | The number of active snapshot list operations for the snapshot service. |
| 567 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_FIND_LATEST_OPERATIONS_COUNTER` | application | The number of active snapshot find-latest operations for the snapshot service. |
| 568 | `SEQUENCER_SNAPSHOT_SERVICE_ACTIVE_DESCRIBE_OPERATIONS_COUNTER` | application | The number of active describe operations in the snapshot service. |
| 569 | `SEQUENCER_SNAPSHOT_SERVICE_TOTAL_DESCRIBE_OPERATIONS_COUNTER` | application | The total number of describe operations in the snapshot service. |
| 570 | `SEQUENCER_SNAPSHOT_SERVICE_DESCRIBE_ERROR_COUNT` | application | The number of terminal describe-operation errors on the snapshot service. |
