# SessionBuilder

Configure a session, connect, send and close:

```rust,ignore
use std::sync::Arc;
use std::time::Duration;
use ergo_aeron_cluster::{SessionBuilder, StaticCredentials};

fn main() -> Result<(), ergo_aeron_cluster::ClusterError> {
    let session = SessionBuilder::default()
        .ingress_channel("aeron:udp?endpoint=localhost:9010")?
        .egress_channel("aeron:udp?endpoint=localhost:9020")?
        .credentials(Arc::new(StaticCredentials::from_utf8("user:pass")))
        .message_timeout(Duration::from_secs(5))?;

    session.validate()?;
    let mut client = session.connect("/path/to/aeron-dir")?;
    client.offer(b"application payload")?;
    client.close()
}
```

| Session setting | When to use it |
|---|---|
| `ingress_channel` | send requests to a known leader here. For several possible leaders use the [member map (`ingress_endpoints`)](#multi-member-ingress-ingress_endpoints) |
| `egress_channel` | an address of this host that the cluster can reach: the answers come here |
| `credentials` | only for a cluster that authenticates its clients |
| the argument of `connect` | the directory of the media driver on this host |

To read the answers and keep the session alive, poll it in a loop
([Egress listeners](egress-listeners.md)).

## Connect inside a loop

{{#include ../../../cluster/README.md:connect-in-loop}}

`AsyncClusterConnect` uses Aeron's async adds for the egress subscription
and the ingress publications, including any publication a REDIRECT asks for.
After a `NewLeaderEvent`, the established client's `poll` also uses an async
add. It adopts the connected publication before `message_timeout` expires
only while the new leader's egress image is open.

## Message sizes

Check them once, at start-up: `offer` takes payloads up to
`ingress_max_message_length()` and `try_claim` up to
`ingress_max_payload_length()` (when smaller), each less
`AeronCluster::SESSION_HEADER_LENGTH`. A REDIRECT or a new leader re-adds the
configured ingress channel, changing only a unicast endpoint (IPC and
multicast channels stay as they are), so the limits hold across failover.

## Multi-member ingress: `ingress_endpoints`

When you do not know which member leads, name them all. Do it as well when no
message may be lost to a leader change during the connect: with one unicast
`ingress_channel`, messages sent before the next poll can go to the old leader
([Limitations](compatibility.md#limitations)). Use `ingress_endpoints`
instead of `ingress_channel`, or beside it:

```rust,ignore
let session = SessionBuilder::default()
    .ingress_endpoints("0=host-a:9010,1=host-b:9010,2=host-c:9010")?
    .egress_channel("aeron:udp?endpoint=localhost:9020")?;
```

Write `member_id=host:port` pairs separated by commas, with no `aeron:` prefix.
Use the cluster's own member ids: an OK from a leader the map does not name ends
the connect. They need not be sorted or contiguous. A missing `=`, a non-numeric id, an
empty endpoint, an empty map or a duplicate id fails at this call, not at
`validate()` or the first `poll()`.

The fan-out sends one `SessionConnectRequest`, not one per member, as Java's
client does: a second copy reaching the leader would leave a session behind.

The fan-out skips a member whose publication cannot be added and connects
through the others. The add's error ends the connect only once no member is
left. A REDIRECT keeps only the leader's member, so a leader that cannot be
added still ends the connect. A driver that is still closing an endpoint answers
"temporarily unavailable": that member is not skipped but added again, until the
connect times out. `ClusterError::Timeout` names the skipped members in
`skipped_members`.

<div class="ergon-anim" data-anim="fanout-connect" data-title="Multi-member ingress: connect to all, keep the leader's"></div>

*Animation, in words:* with three endpoints, `connect` (and `connect_async`)
starts an async add of
one ingress publication per member. It takes the first publication that
connects (here member 0, a follower; illustrative) and sends one
`SessionConnectRequest` with a fresh correlation id (7) on it alone. The
follower answers `SessionEvent(REDIRECT)` echoing 7 and naming leader member 2.
The client drops member 0's publication, closes member 1's, and keeps member
2's, which has been connecting since the start, so no new add is needed
(when the redirect names the same endpoint string as the map). It
sends a new request with id 8 once that publication connects; only a
`SessionEvent` or `Challenge` echoing the current id counts. The leader
answers `SessionEvent(OK)` echoing 8, and the client keeps only the leader's
publication: one session, two round trips (one if the first member to
connect leads). When the leader is already known, a single
`ingress_channel` is cheaper: the other publications exist only to be closed.
