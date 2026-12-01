# Package scope

crates.io ships each crate's source, its README, and the manifest.

Not published: tests, fixtures, samples, benches, the book, Java harnesses,
and upstream reference trees. Those live on GitHub.

| Crate | crates.io |
|-------|-----------|
| `ergo-sbe` | generator |
| `ergo-aeron-cluster` | Cluster client |
| `ergon-tune` | host and NIC checks |

Samples and `ergo-sbe-benchmarks` are `publish = false`, as are
`ergo-sbe-inspect` ([Inspect bytes with no codec](../inspect/overview.md);
not on crates.io yet) and its test-support crate `ergo-sbe-inspect-oracle`,
and `ergo-aeron-tools` ([`ergo-aeron`](../ergo-aeron/overview.md); not on crates.io yet). Cluster codecs are
`#[doc(hidden)] pub` in `cluster_codec_types`, re-exported for integration
tests and benches only, not a stable consumer API. Use `AeronCluster` for
normal usage.

Apache-2.0.
