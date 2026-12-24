# Cluster RFQ

RFQ (request for quote) codecs, two clients over a test cluster that echoes
every message, and one over a real RFQ cluster.

- `rfq_client`: sends the create, quote and accept commands, encoded with
  generated codecs. It does not read the echoes.
- `auction_client`: sends five rising bids and prints the echoes.
- `rfq_roundtrip`: adds an instrument and creates an RFQ on the Aeron
  Cookbook's RFQ cluster, and waits for its answer. Start that cluster first:
  the [example's header](https://github.com/mimran1980/ergon/blob/main/samples/cluster-rfq/examples/rfq_roundtrip.rs)
  says how.

Source: [`samples/cluster-rfq/`](https://github.com/mimran1980/ergon/tree/main/samples/cluster-rfq)

```sh
just fetch-aeron-jars
cargo run --manifest-path samples/cluster-rfq/Cargo.toml --features test-harness --example rfq_client
cargo run --manifest-path samples/cluster-rfq/Cargo.toml --features test-harness --example auction_client

# With the Cookbook's RFQ cluster running, its media driver in <dir>:
RFQ_AERON_DIR=<dir> cargo run --manifest-path samples/cluster-rfq/Cargo.toml --example rfq_roundtrip
```

The first two need a JDK 25 (17 or newer); see
[Java for Archive and Cluster](../deploy/java.md).
