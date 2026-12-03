# Cluster tutorial

End-to-end walkthrough: launch a test cluster, connect a session, offer
messages, poll events, send keep-alives, and close. The best starting point
for the ergo-aeron-cluster client lifecycle.

Source: [`samples/cluster-tutorial/src/main.rs`](https://github.com/mimran1980/ergon/blob/main/samples/cluster-tutorial/src/main.rs)

See also: [Cluster client overview](../cluster/overview.md)

```sh
just fetch-aeron-jars
cargo run --manifest-path samples/cluster-tutorial/Cargo.toml
```

Requires a JDK 25 (17 or newer) and the Aeron release jars; see
[Java for Archive and Cluster](../deploy/java.md).
