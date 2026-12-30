# Cluster tutorial

Start here for the cluster client. The sample starts a one-node test cluster,
connects a session, sends three messages, checks that each comes back, and
closes the session. From a checkout of the repository, with a JDK 17 or newer (CI
uses 25) and [`just`](https://just.systems):

```sh
just fetch-aeron-jars
cargo run --manifest-path samples/cluster-tutorial/Cargo.toml
```

The one-node run checks three replies. Use the three-node test for the separate
case of a lost answer during a leader change. Neither gives a recovery time or a
guarantee of one delivery per command.

- [`src/main.rs`](https://github.com/mimran1980/ergon/blob/main/samples/cluster-tutorial/src/main.rs):
  connect, send, close.
- [`src/lib.rs`](https://github.com/mimran1980/ergon/blob/main/samples/cluster-tutorial/src/lib.rs):
  the client loop, `exchange`. It offers a refused message again until a
  deadline. After a leader change you choose what happens to a message with no
  answer: send it again, or stop because its outcome is unknown. A message sent
  again may reach the service twice, so it needs an id the service checks.
- [`tests/leader_change.rs`](https://github.com/mimran1980/ergon/blob/main/samples/cluster-tutorial/tests/leader_change.rs):
  the leader of a three-node cluster takes a message and dies without an answer.
  The same loop gets its answers from the next leader, or stops, as told.

The loop is printed, with the rules behind it, in
[Egress listeners](../cluster/egress-listeners.md#the-loop).

`cargo test` with the same manifest runs the leader change. Which Java to use:
[Java for Archive and Cluster](../deploy/java.md).
