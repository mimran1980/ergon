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

You also need, already running:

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
   `new_leader_timeout` bounds the wait.
4. **New leader.** A `NewLeaderEvent` with a higher term names the leader and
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

## Features and harness

{{#include ../../../cluster/README.md:harness}}

Limitations, versions, failure modes and what CI runs against a live cluster:
[Compatibility](./compatibility.md).
