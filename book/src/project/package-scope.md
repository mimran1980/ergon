# Package scope

crates.io ships each crate's source, its README, and the manifest.

Not published: tests, fixtures, samples, benches, the book, Java harnesses,
and upstream reference trees. Those live on GitHub.

| Crate | crates.io |
|-------|-----------|
| `ergo-sbe` | generator |
| `ergo-aeron-cluster` | Cluster client |
| `ergon-tune` | host and NIC checks |
| `ergo-sbe-inspect` | [run-time decoding](../inspect/overview.md) and the `sbe-inspect` filter |
| `ergo-aeron-tools` | [`ergo-aeron-tools`](../ergo-aeron-tools/overview.md) |

Samples, `ergo-sbe-benchmarks`, `ergo-aeron-cluster-test-harness`, `ergo-cpus`,
`ergo-sbe-inspect-oracle` (test support), `ergo-sbe-fuzz` and
`ergo-sbe-miri-fixtures` are `publish = false`. Cluster codecs are
`#[doc(hidden)] pub` in `cluster_codec_types`, re-exported for integration
tests and benches only, not a stable consumer API. Use `AeronCluster` for
normal usage.

Apache-2.0.
