# Cluster client

`ergo-aeron-cluster` is an experimental Rust client for Aeron Cluster. It uses
ergo-aeron for transport and ergo-sbe-generated codecs for Aeron's Cluster
protocol.

> Hobby project. Do not use it as a production substitute for official Aeron
> Cluster client support.

```toml
[dependencies]
ergo-aeron-cluster = "0.1"
```

The driver moves messages on this host. The cluster runs the service and sends
answers to your egress (reply) address. Start both before you connect. The last
column links to the software for each.

| What | Where | Get it |
|---|---|---|
| an Aeron media driver | on the client's host. You pass its directory to `connect` | [ergo-aeron-driver](https://crates.io/crates/ergo-aeron-driver), or Aeron's own |
| a cluster | anywhere that can reach the client's egress address | Aeron's Java ([versions and settings](../deploy/java.md)) |

To see a session with neither, run the
[cluster tutorial](../samples/cluster-tutorial.md): it starts both. To write your
own, start with [SessionBuilder](session-builder.md).

## Scope

{{#include ../../../cluster/README.md:scope}}

Where the crate sits between your loop and the Java cluster:

{{#include ../diagrams/cluster-boundary.html}}

## Session lifecycle

<div class="ergon-anim" data-anim="cluster-session-lifecycle" data-title="Cluster client session: connect, keep alive, fail over, close"></div>

*Animation, in words:* the client has one ingress publication to the leader and one
egress subscription. Until the handshake succeeds it is `Closed`.

1. **Connect.** `connect()` offers one `SessionConnectRequest`, which lands
   once, because each request opens a session. If the cluster sends a
   `Challenge`, the client answers with a `ChallengeResponse` under a new
   correlation id. A `SessionEvent(OK)` that echoes the current id gives
   `Connected`. A handshake send that returns `NotConnected` is retried
   within the connect deadline. One `message_timeout` covers the transport
   adds, the handshake and redirects. `connect()` waits: see
   [where to call it](https://docs.rs/ergo-aeron-cluster/latest/ergo_aeron_cluster/struct.AeronCluster.html#method.connect).
2. **Keep alive.** `poll` never sends keep-alives. Call `keep_alive_if_due`
   from the same loop. While `Connected`, it sends a 24-byte
   `SessionKeepAlive` every `message_timeout / 4`, clamped to 50–1000 ms.
   The call reads the clock. A busy-spin loop calls `keep_alive_if_due_at` with
   the time it already has.
3. **Leader lost.** When the bound egress image closes, or an offer is refused
   with `NotConnected` or `Closed`, the state becomes `AwaitingNewLeader`.
   `new_leader_timeout` bounds the wait. Only a `NewLeaderEvent` ends it well:
   a leader that was quiet for more than 5 s and comes back may have been
   replaced, so the client sends it nothing.
4. **New leader.** A `NewLeaderEvent` with a higher term, or the first one with
   the term of the connect's OK, names the leader and
   carries the members' ingress endpoints. The client binds to the new egress
   image and starts an async add for the leader's ingress publication. A poll
   adopts the connected publication and returns the session to `Connected`
   only before `message_timeout` expires and while the egress image is open.
   If that image closes while ingress is pending, the client drops the pending
   ingress and starts a fresh `new_leader_timeout` wait.
5. **Close.** An accepted `SessionEvent(CLOSED)` for this session goes straight
   to `Closed` in that poll and clears pending ingress. A new leader can close
   the session before its `NewLeaderEvent`. A close in the tracked term must
   match the tracked egress image when known. A later `NewLeaderEvent` with a
   higher term supersedes the close in the same poll. `MaxPositionExceeded`
   moves the session to `PendingClose` until polling advances it to `Closed`.
   `close()` goes straight to `Closed` and attempts a `SessionCloseRequest`
   when the session and its ingress are connected.

Each message carries a 32-byte session header. While the session awaits a new
leader, offers return `NotConnected`, which `is_retryable()` accepts. Keep
polling between attempts. `BackPressured` is retryable too but has no timeout
of its own, so give every retry loop a deadline. If either wait expires,
polling returns `Disconnected` and closes the session. Offers then return
`SessionClosed`, which is final. A decode or callback error consumes the failing
message and leaves later messages for the next polls. After the session closes,
both poll methods return zero. Endpoints and field
values in the animation are illustrative.

## Send and poll cost

**A connected client can skip work.** A send now uses the claim's own
length. A poll tries the usual message first and can return before handling
state changes. These are changes to the **client** that uses generated SBE
code. See also [what the generator changed](../sbe/design-notes/generated-speed.md#the-last-round).

[The test](https://github.com/mimran1980/ergon/blob/main/cluster-test-harness/examples/client_hot_path.rs)
uses a local Aeron driver and a simulated leader. Both run on the same host
and exchange 64-byte payloads over shared memory. Callgrind counted x86-64
instructions in the client. Lower is better. The figures are rounded counts
for the whole operation. They do not measure network time, failover or the
cost of any one edit. The excerpts come from `cluster/src/client.rs` and
`fragment.rs`. The measured baseline matches the tagged client. Current
source also includes later fixes.

### Reserve space with `try_claim`

Use a claim to write directly into a single frame. The test copies in a
payload and commits the frame.

**Before · 0.1.48**

{{#include ../snippets/speed-0.1.48.md:claim}}

**After · current**

{{#include ../snippets/speed-current.md:claim}}

**Why:** The old client had a separate overflow error and stored a second
payload length to compute the slice end. Now an overflow saturates to the
largest size and the size limit rejects it. The claim already ends where
the payload ends. **Measured** 221 to 148 instructions per send.
**Inferred** inlining and the simpler slice avoid work on the success path.
The test still copies the payload in both versions.

### Send an existing buffer with `offer`

**Before · 0.1.48**

{{#include ../snippets/speed-0.1.48.md:offer}}

**After · current**

{{#include ../snippets/speed-current.md:offer}}

**Why:** The separate overflow error also disappears here. A small offer
still calls `try_claim` and copies the bytes. It uses the simpler claim
path above. **Measured** 261 to 151 instructions per offer. **Inferred**
both edits can help. The counts cannot separate them or tell us how a
fragmented message performs.

### Poll with messages ready

**Before · 0.1.48**

{{#include ../snippets/speed-0.1.48.md:message}}

**After · current**

{{#include ../snippets/speed-current.md:message}}

**Why:** The old decoder checked the header, selected among all message
types, then tested the session body. Now a checked session decoder handles
an ordinary message directly. If that fails, the general decoder still
handles events and errors. **Measured** 251 to 173 instructions per
delivered message. A poll can deliver several. **Inferred** bypassing
general dispatch helps, along with the session checks below.

### Poll with nothing ready

**Before · 0.1.48**

{{#include ../snippets/speed-0.1.48.md:empty}}

**After · current**

{{#include ../snippets/speed-current.md:empty}}

**Why:** With no event or error, the client used to check for a pending
publication and run the state transition logic. A connected session with
a live reply stream can now return immediately. **Measured** 339 to 266
instructions per empty poll. **Inferred** the early return saves work
even when there is no frame to decode.

## Features and harness

{{#include ../../../cluster/README.md:harness}}

Limitations, versions, failure modes and what CI runs against a live cluster:
[Compatibility](./compatibility.md).
