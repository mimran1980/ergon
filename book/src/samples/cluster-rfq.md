# Cluster RFQ

Three clients that send a command to a cluster and check the service's answer.
They share the [cluster tutorial](cluster-tutorial.md)'s loop, and each exits
with an error when an answer is missing or is not the one expected.

A message sent again after a leader change may reach the service twice, so it
needs an id the service checks. These services do not check one, so bids and RFQ
commands are never sent again: the client reports that the outcome is unknown.
Adding an instrument is the exception, because adding it twice changes nothing.

Use the auction for bid rules, the echo test to check request-for-quote (RFQ)
bytes and the Cookbook service to check acceptance. An echo alone cannot show
whether a service would accept the command.

| Example | Service it talks to | What it checks |
|---|---|---|
| `auction_client` | Aeron's `BasicAuctionClusteredService`, in a test cluster | of three bids, the first and the highest win, and one that only equals the best price loses |
| `rfq_client` | an echo service, in a test cluster | the create, quote and accept commands of a request for quote (RFQ) come back whole |
| `rfq_roundtrip` | the [Aeron Cookbook](https://github.com/aeron-io/aeron-cookbook-code)'s RFQ cluster, which you start yourself | the cluster accepts a new instrument, then an RFQ on it |

The RFQ commands use codecs generated from the Cookbook's schema.

Source: [`samples/cluster-rfq/`](https://github.com/mimran1980/ergon/tree/main/samples/cluster-rfq)

```sh
just fetch-aeron-jars
cargo run --manifest-path samples/cluster-rfq/Cargo.toml --features test-harness --example auction_client
cargo run --manifest-path samples/cluster-rfq/Cargo.toml --features test-harness --example rfq_client
```

The test clusters need a JDK 25 (17 or newer) and the Aeron release jars; see
[Java for Archive and Cluster](../deploy/java.md). For `rfq_roundtrip`, the top
of [`examples/rfq_roundtrip.rs`](https://github.com/mimran1980/ergon/blob/main/samples/cluster-rfq/examples/rfq_roundtrip.rs)
says how to start the Cookbook's cluster.
