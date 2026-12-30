# Introduction

ergon is a set of Rust crates and Kubernetes add-ons for low-latency trading. Each
works on its own. SBE (Simple Binary Encoding) uses a schema to define the bytes
of a message. Aeron's driver moves those bytes and its archive records them. A
busy-spinning thread polls without sleeping. Choose a tool by task and follow
the last column.

| You have | Use | Start at |
|---|---|---|
| An [SBE](https://www.fixtrading.org/standards/sbe/) schema, and want to encode and decode in Rust | `ergo-sbe`, a code generator that runs in `build.rs` | [Getting started](sbe/getting-started.md) |
| SBE bytes and a schema, but no compiled codec | `ergo-sbe-inspect`, a library and the `sbe-inspect` command | [Inspect bytes with no codec](inspect/overview.md) |
| A running Aeron media driver or archive | `ergo-aeron-tools`, a terminal screen and a command | [ergo-aeron-tools](ergo-aeron-tools/overview.md) |
| An Aeron Cluster to connect to | `ergo-aeron-cluster`, a client. Experimental | [Cluster client](cluster/overview.md) |
| A Linux host for a latency-sensitive process | `ergon-tune`, which names the settings that may slow it. It changes nothing | [Host checks](tune/overview.md) |
| A Kubernetes pod with a busy-spinning thread | the `ergon-shared-cpus` chart: exclusive CPUs for the thread, shared ones for its helpers | [Shared CPUs](deploy/shared-cpus.md), then [latency pods](deploy/latency-pods.md) |

Everything is 0.x alpha: any release may break the API, with no deprecation
period. Commit `Cargo.lock`, and read the
[changelog](https://github.com/mimran1980/ergon/blob/main/CHANGELOG.md) before you
upgrade. What 1.0 needs: [Road to 1.0](project/road-to-1.0.md).

The crates need Rust 1.99 or newer. In the sidebar, **start here** holds the pages
to read first and **in depth** the reference behind them.

## How ergo-sbe fits together

```mermaid
flowchart LR
  schema["schema XML"] --> gen["ergo-sbe in build.rs"]
  gen --> enc["try_wrap or wrap"]
  enc --> fields["fields in wire order"]
  fields --> bytes["SBE frame"]
  bytes --> dec["try_decode"]
  dec --> view["flyweight view or owned snapshot"]
```

A message written out of schema order does not compile. You size the buffer
exactly before you write ([Buffer sizing](sbe/core-concepts/buffer-sizing.md)), and
bytes from outside go through a checked constructor that returns `Result`
([Trust boundary](sbe/core-concepts/trust-boundary.md)). The generator runs at
build time only: your program does not link it.

Nested groups use closures:

```rust,no_run
{{#include ../../samples/sbe-feature-tour/src/lib.rs:encode_sample_car}}
```
*(From the `sbe-feature-tour` sample, compiled and run in CI.)*

Tests compare the bytes with sbe-tool's
([compatibility profile](https://github.com/mimran1980/ergon/blob/main/docs/SBE_COMPATIBILITY.md)),
and check that encoding and decoding allocate nothing
([allocation_count_test](https://github.com/mimran1980/ergon/blob/main/sbe/tests/allocation_count_test.rs)).
Speed against sbe-tool: [Benchmarks](sbe/benchmarks.md).

## The animations

**Next** and **Back** move one step, **Play** runs the whole sequence, and the
timeline can be dragged. Inside a diagram the arrow keys step and Space plays or
pauses. A reduced-motion setting turns movement off. The text beside each diagram
says the same, so nothing is lost without JavaScript. Movement is not a timing.
