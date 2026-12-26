# ergo-aeron-cluster

[![Crates.io](https://img.shields.io/crates/v/ergo-aeron-cluster)](https://crates.io/crates/ergo-aeron-cluster)
[![CI](https://github.com/mimran1980/ergon/actions/workflows/ci.yml/badge.svg)](https://github.com/mimran1980/ergon/actions/workflows/ci.yml)
[![API Docs](https://docs.rs/ergo-aeron-cluster/badge.svg)](https://docs.rs/ergo-aeron-cluster/)
[![Book](https://img.shields.io/badge/book-mimran1980.github.io%2Fergon-blue)](https://mimran1980.github.io/ergon/cluster/overview.html)

`ergo-aeron-cluster` is an experimental Rust client for Aeron Cluster. It uses
ergo-aeron for transport and ergo-sbe-generated codecs for Aeron's Cluster
protocol. For plain Aeron, without a cluster, use
[ergo-aeron](https://crates.io/crates/ergo-aeron) ([book](https://mimran1980.github.io/ergo-aeron/)).

> Hobby project. Do not use it as a production substitute for official Aeron
> Cluster client support.

## Full documentation

The [ergon book](https://mimran1980.github.io/ergon/) is the full
guide (also linked from this crate on
[docs.rs](https://docs.rs/ergo-aeron-cluster/)):

- [Cluster Client overview](https://mimran1980.github.io/ergon/cluster/overview.html)
- [SessionBuilder](https://mimran1980.github.io/ergon/cluster/session-builder.html)
- [Egress Listeners](https://mimran1980.github.io/ergon/cluster/egress-listeners.html)
- [Chained Message Decoding](https://mimran1980.github.io/ergon/cluster/chained-decoding.html)

API reference: [docs.rs/ergo-aeron-cluster](https://docs.rs/ergo-aeron-cluster/).

## Scope

<!-- ANCHOR: scope -->
The crate implements client-side operations:

- synchronous and poll-driven connection;
- ingress `offer` and explicit `try_claim`;
- egress polling into one listener: `AeronCluster::poll`, or
  `controlled_poll_egress` for per-fragment flow control;
- authentication challenges and credentials;
- keep-alives and close requests;
- session events, administrative responses, and leader changes.

The Java Aeron process still provides the media driver, archive, consensus
module, clustered services, election, recovery, and operational tooling. This
crate implements none of those server-side components.
<!-- ANCHOR_END: scope -->

## Configure a client

`SessionBuilder` is the supported configuration entry point:

```rust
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
    client.close()?;
    Ok(())
}
```

<!-- ANCHOR: connect-in-loop -->
`connect` waits for the cluster, so call it before your loop. Inside a loop that
serves other feeds, poll `connect_async` once a turn, on an Aeron client that
you started before the loop. No poll then waits:

```rust,no_run
use ergo_aeron::Aeron;
use ergo_aeron_cluster::{AeronCluster, ClusterError, SessionBuilder};

fn run(started_client: Aeron) -> Result<AeronCluster, ClusterError> {
    let mut connecting = SessionBuilder::default()
        .ingress_channel("aeron:udp?endpoint=localhost:9010")?
        .egress_channel("aeron:udp?endpoint=localhost:9020")?
        .aeron(started_client)
        .connect_async(""); // no driver directory: your client has its own
    loop {
        // Poll your other feeds here.
        if !connecting.poll()? {
            return connecting.finish();
        }
    }
}
```

Without `.aeron(..)` the first poll creates the client, and stalls the loop while
the media driver is not up: 10 seconds by default. How to reconnect after a
`Timeout`: [`AeronCluster::connect`](https://docs.rs/ergo-aeron-cluster/latest/ergo_aeron_cluster/struct.AeronCluster.html#method.connect).
The crate needs no Tokio or other async runtime: `AsyncClusterConnect` is a state
machine, not a Rust `Future`.
<!-- ANCHOR_END: connect-in-loop -->

`AsyncClusterConnect` uses Aeron's async adds for the egress subscription
and the ingress publications, including any publication a REDIRECT asks for.
After a `NewLeaderEvent`, the established client's `poll` also uses an async
add. It adopts the connected publication before `message_timeout` expires
only while the new leader's egress image is open.

Check message sizes once, at start-up: `offer` takes payloads up to
`ingress_max_message_length()` and `try_claim` up to
`ingress_max_payload_length()` (when smaller), each less
`AeronCluster::SESSION_HEADER_LENGTH`. A REDIRECT or a new leader re-adds the
configured ingress channel, changing only a unicast endpoint (IPC and
multicast channels stay as they are), so the limits hold across failover.

## Egress and errors

<!-- ANCHOR: egress -->
Implement `EgressListener` (only `on_message` is required) and call
`AeronCluster::poll` every loop iteration. One call reads egress, passes this
session's messages to the listener (other sessions' are dropped), and drives
the session state: failover to a new leader, the leader and message timeouts,
close. A `fragment_limit` of 0 drives the state alone. An accepted
`SessionEvent(CLOSED)` closes the session directly, including when it arrives
from a newer term before that leader announces itself. Both poll methods
return zero once the session is closed.

The [cluster tutorial](https://github.com/mimran1980/ergon/blob/main/samples/cluster-tutorial/src/lib.rs)
has the whole loop: poll, keep-alives, sends and retries, and a leader change.
Its rules:

- Test for `Closed`, because a poll of a closed session returns zero, not an error.
- `poll` sends no keep-alives: call `keep_alive_if_due` in the same loop.
- A retryable error from it, or from `offer`, means back pressure or a lost
  leader. Poll on, and offer the message again next turn.
- Give your sends a deadline. A lost leader ends in a new one or a closed
  session, but back pressure lasts as long as the cluster stops reading.
- An accepted `offer` is not an answer. A leader that dies may take the message
  with it, or process it and never answer.
- A message sent again to the new leader may reach the service twice, so give it
  an id the service checks. If the service has no such check, do not send again:
  report that the outcome is unknown.
- Add an idle strategy when `poll` returns zero, unless the thread may spin.

| Callback | Default | Override to |
|---|---|---|
| `on_message` | required | handle application payloads |
| `on_message_with_reserved_value` | calls `on_message` | read the Aeron header's reserved value (a send stamp) |
| `on_session_event`, `on_new_leader` | ignore | observe lifecycle; the client acts on them itself |
| `on_challenge`, `on_admin_response` | ignore | observe auth challenges, snapshot replies |
| `on_extension_message` | ignore | read frames of another template or schema |

For per-fragment flow control, implement `ControlledEgressListener` and call
`AeronCluster::controlled_poll_egress`: `on_message` and `on_extension_message`
return a `ControlledAction` (`Abort`, `Break`, `Commit`, or `Continue`) matching
Aeron's `ControlledFragmentHandler.Action`.

A payload slice is valid only inside the callback: copy what you keep.

Protocol errors, listener panics, keep-alive failures, publication failures, and
reconnect failures are returned as `ClusterError`. A decode or callback error
consumes the failing message and leaves later messages for another poll.
Application payloads, credentials, challenges, and binary response data remain
byte slices. Text fields declared by the protocol are validated before being
exposed as `&str`.

The high-level client, configuration, listener, state, error, offer, and claim
types are the consumer-facing surface. The generated protocol codecs are also
reachable, for advanced direct encode/decode, through the `cluster_codec_types`
module, but that module is `#[doc(hidden)]` and not a stable API: it exists
for repository tests and low-level experimentation, and its shape may change
in any release. Normal applications should use `AeronCluster`.
<!-- ANCHOR_END: egress -->

## Decoding chained session messages (advanced)

A `SessionMessageHeader` is followed by application payload bytes (another SBE
message). Use `get_metadata().remaining()` to get the payload byte slice, then
`AnyMessage::decode` to parse the next message. This uses the non-stable
`cluster_codec_types` seam described above:

```rust,no_run
use ergo_aeron_cluster::cluster_codec_types::*;

fn decode_chained() -> Result<(), Box<dyn std::error::Error>> {
    // Encode: SessionMessageHeader (32 bytes) + SessionKeepAlive (24 bytes).
    // Both lengths are const, so size the frame on the stack.
    let mut buf = [0u8; SessionMessageHeaderEncoder::ENCODED_LENGTH
        + SessionKeepAliveEncoder::ENCODED_LENGTH];

    // fixed() writes the whole fixed block and is the only path to the
    // tail stages; into_remaining_mut() exists only once it has been called.
    let enc = SessionMessageHeaderEncoder::wrap_and_apply_header(&mut buf, 0)
        .fixed(&SessionMessageHeaderFixedFields {
            leadership_term_id: 7,
            cluster_session_id: 99,
            timestamp: 42,
        });

    // into_remaining_mut() returns the unwritten region after this message
    SessionKeepAliveEncoder::wrap_and_apply_header(enc.into_remaining_mut(), 0)
        .fixed(&SessionKeepAliveFixedFields {
            leadership_term_id: 7,
            cluster_session_id: 99,
        });

    // Decode the first message
    let smh = SessionMessageHeaderDecoder::decode(&buf, 0)?;

    // get_metadata().remaining() returns bytes after the header (SessionKeepAlive)
    let tail = smh.get_metadata().remaining();
    assert_eq!(tail.len(), SessionKeepAliveEncoder::ENCODED_LENGTH);

    // Decode the next message via AnyMessage
    match AnyMessage::decode(tail, 0)? {
        AnyMessage::SessionKeepAlive(dec) => {
            assert_eq!(dec.cluster_session_id(), 99);
            // Fully decoded: nothing left
            assert!(dec.get_metadata().remaining().is_empty());
        }
        _ => panic!("unexpected message type"),
    }
    Ok(())
}
```

`get_metadata().buffer()` returns the entire original buffer (header + payload).

## Features and harness

<!-- ANCHOR: harness -->
The published crate has no features. Aeron's C is linked into your binary, so
it runs with no `libaeron` library on the loader path. On Apple silicon,
Linux (x86-64 glibc or musl, arm64 glibc) and Windows x86-64 (MSVC, not tested
here) the build links ergo-aeron's prebuilt static libraries. No other target
builds. To compile Aeron for your CPU
instead, set `ERGO_AERON_SYS_C_MARCH=native`, which needs CMake 3.30 or newer, C
and C++ compilers and `make`.

Java Cluster launch support lives in the unpublished workspace crate
`ergo-aeron-cluster-test-harness` and requires a JDK (17 or newer; CI runs
Temurin 25) plus the Aeron release jars, which its build script downloads. See
[Java for Archive and Cluster](https://mimran1980.github.io/ergon/deploy/java.html)
for which Java to run the cluster on and the recommended JVM and Aeron settings:

```sh
just fetch-aeron-jars
just test-aeron-cluster-harness
```

The harness, examples, integration tests, reference codecs, and benchmarks are
excluded from the published crate package.

## Verify the crate

```sh
cargo test -p ergo-aeron-cluster
cargo clippy -p ergo-aeron-cluster --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p ergo-aeron-cluster --no-deps
cargo bench -p ergo-aeron-cluster --no-run
cargo package -p ergo-aeron-cluster --list --allow-dirty
```

Run `just bench-cluster` for the maintained codec comparisons. See
[sbe/BENCHMARKS.md](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md)
for the common benchmark rules.
<!-- ANCHOR_END: harness -->

## Limitations

See the [Compatibility](https://mimran1980.github.io/ergon/cluster/compatibility.html)
page in the book for supported stacks, failure modes, and current limitations.

Apache-2.0.
