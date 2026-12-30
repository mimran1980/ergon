```rust,ignore
{{#include ../../../sbe/benchmarks/benches/perf_parity_bench.rs:decode_scalar}}
```
*(From [`perf_parity_bench.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/perf_parity_bench.rs). The cluster rows are in [`cluster_codec_bench.rs`](https://github.com/mimran1980/ergon/blob/main/cluster/benches/cluster_codec_bench.rs).)*

Match the lane to your build. Use `lto` if the compiler optimises across
crates at link time and `no-lto` for the comparison without it. Each invocation
is one benchmark run. Mean cost averages the run means in nanoseconds (ns).
Compare ratios within a row. A pass against a ceiling above 1 can allow a
slower result. An inconclusive comparison gives no reason to prefer either
codec. Neither verdict predicts the latency of a single live message.

For Cluster, `encode` writes and `decode` reads. A session message header
identifies the session for application data. A keep-alive holds the session
open. A session event reports a change or response. The claim example writes
into reserved space. These operations exclude network delivery.
