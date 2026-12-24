# Introduction

ergon is a set of Rust crates you can use on their own. `ergo-sbe` generates
[Simple Binary Encoding](https://www.fixtrading.org/standards/sbe/) codecs.
`ergo-aeron-cluster` is an experimental Aeron Cluster client. `ergon-tune`
reads a host and names the settings that will wreck a tail latency. The
Kubernetes pieces give a pod exclusive CPUs and a latency-pod policy. You do
not need a cluster to generate a codec, and you do not need the other crates
to use one of them.

0.x alpha: any release may break the API, with no deprecation period. Pin
exact versions and read the changelog before upgrading. Exit criteria:
[Road to 1.0](project/road-to-1.0.md).

## How to read this book

The sidebar has one part per module. A module with deep pages has two parts,
**start here** (the light pages) and **in depth**. Stop after the light pages
and go to the next module, or carry on into the deep pages. Each module's
samples sit in its own part, and the [detail chapters](#detail-chapters) are
linked by name.

| Module (sidebar part) | Light pages | Deep pages | For |
|---|---|---|---|
| ergo-sbe | [Getting started](sbe/getting-started.md), [feature tour](sbe/feature-tour.md) | [Core concepts](sbe/core-concepts.md), [configuration](sbe/configuration.md), [recipes](sbe/recipes.md), [design notes](sbe/design-notes.md), [benchmarks](sbe/benchmarks.md), [samples](samples/overview.md) (including [build patterns](samples/build-patterns.md) and the [buffer sizing guide](samples/buffer-sizing.md)) | Anyone with an SBE schema who wants Rust codecs |
| ergo-sbe-inspect | [Inspect bytes with no codec](inspect/overview.md), [the `sbe-inspect` filter](inspect/filter.md) | [How a reading is chosen](inspect/ranking.md), [framing detection](inspect/framing.md) | Anyone who has SBE bytes and schemas but no compiled codec |
| ergo-aeron-tools | [ergo-aeron-tools](ergo-aeron-tools/overview.md), [live messages](ergo-aeron-tools/messages.md), [scripts and pipes](ergo-aeron-tools/cli.md) | [Driver tabs](ergo-aeron-tools/driver.md), [counters](ergo-aeron-tools/counters.md), [attached or embedded](ergo-aeron-tools/modes.md), [archive tabs](ergo-aeron-tools/archive.md), [in Kubernetes](ergo-aeron-tools/kubernetes.md) | Anyone who runs an Aeron media driver or archive |
| ergo-aeron-cluster | [Cluster client](cluster/overview.md), [cluster tutorial](samples/cluster-tutorial.md) | [SessionBuilder](cluster/session-builder.md), [egress](cluster/egress-listeners.md), [chained decoding](cluster/chained-decoding.md), [compatibility](cluster/compatibility.md), [HA order book](samples/cluster-ha-orderbook.md), [RFQ](samples/cluster-rfq.md) | Anyone who needs an Aeron Cluster client (experimental) |
| ergon-tune | [Host checks](tune/overview.md) | None: one page | Anyone starting a process on a latency host |
| Kubernetes and deployment | [Shared CPUs](deploy/shared-cpus.md), [latency pods](deploy/latency-pods.md) | [Low-latency hosts](deploy/overview.md) and its pages | Anyone deploying a busy-spin pod |
| Project | [Contributing](project/contributing.md), [Road to 1.0](project/road-to-1.0.md) | [Verification and release](project/verification.md), [performance](project/performance.md), [AI assistance](project/ai-assistance.md) | Contributors and reviewers |

```mermaid
flowchart LR
  schema["schema XML"] --> gen["ergo-sbe in build.rs"]
  gen --> enc["try_wrap or wrap"]
  enc --> fields["fields in wire order"]
  fields --> bytes["SBE frame"]
  bytes --> dec["try_decode"]
  dec --> view["flyweight view or owned snapshot"]
```

A message written out of tail order is a compile error. Checked constructors
return `Result`; the three constructor tiers are specified in one place,
[Trust boundary](sbe/core-concepts/trust-boundary.md). Size the buffer with
the generated length API before you write; the rule table is
[Buffer sizing](sbe/core-concepts/buffer-sizing.md).

## Crates

| Crate | What it does | When to use it |
|---|---|---|
| `ergo-sbe` | Generates Rust SBE codecs from schema XML. Wire layout matches official SBE for the [published profile](https://github.com/mimran1980/ergon/blob/main/docs/SBE_COMPATIBILITY.md). Generated codecs embed `sbe_rt`, so the generator is not on the hot path. | You have an SBE schema and want encode and decode in Rust. `ergo_sbe::generate(source, config)?.write_to_out_dir()?` in `build.rs`, then `include!` or `ergo_sbe::sbe_mod!(name)` ([Depend](sbe/getting-started/depend.md)). |
| `ergo-sbe-inspect` | Reads SBE bytes at run time against any number of schemas: which message, how sure, and every candidate when it cannot choose. No generated code. | You have bytes and schemas but no compiled codec ([overview](inspect/overview.md)). |
| `ergo-aeron-tools` | `ergo-aeron-tools`: an Aeron media driver's counters, streams, errors, loss and messages, and an archive's recordings, in a terminal UI or a pipe. | You run an Aeron driver and want to see what it is doing ([overview](ergo-aeron-tools/overview.md)). |
| `ergon-tune` | Reads the host and names what will wreck a tail latency, and the fix. | At start-up on a latency host. It changes nothing ([Host checks](tune/overview.md)). |
| `ergo-aeron-cluster` | An Aeron Cluster client. | You need a cluster client. Experimental, not a production substitute ([overview](cluster/overview.md)). |

| Piece | What it does | When to use it |
|---|---|---|
| `k8s/nri-shared-cpus` | Gives a pod its exclusive CPUs and the node's shared housekeeping CPUs, and starts every thread on the shared ones so the busy-spin loop keeps its core. | A pod that spins on exclusive CPUs. Chart `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` version `0.1.7`, image `ghcr.io/mimran1980/ergon-shared-cpus:0.1.7`. Prepare the node first ([chapter](deploy/shared-cpus.md)). |
| `k8s/nri-latency-pods` | Node tuning and the hot-pod admission policy: no exec probes, no always-restart sidecars. The grants live in the shared-cpus image. | After the chart. Apply the admission YAML, then label hot pods `ergon.io/latency: hot` ([chapter](deploy/latency-pods.md)). |

Start with `ergo-sbe`. Add another row only for a need you have.

## Flyweight or an owned snapshot

| You have | Use | Cost |
|---|---|---|
| A few fields, and the work finishes while the frame is borrowed | The flyweight decoder (`price()`, and so on) | No whole-message copy |
| A value that must outlive the buffer | The owned `*Domain` snapshot from `with_domain_objects` | Allocates. Tooling and logs, not a hot path |

The full comparison, including `*FixedFields` and the `*Source` trait, is
[Flyweight vs whole struct](sbe/core-concepts/flyweight-vs-struct.md).
Mapping a wire field to an application type (`with_conversion` or
`with_domain_type`) is a different switch:
[with_conversion vs with_domain_type](sbe/configuration/conversion-vs-domain.md).

## Detail chapters

Read these when the light pages are not enough. Each topic is written in full
on the page named here.

| Topic | Chapter |
|---|---|
| Constructor tiers, acting block length, and group tails | [Trust boundary](sbe/core-concepts/trust-boundary.md) |
| `compute_length_with_header` and `*EncodedLength` | [Buffer sizing](sbe/core-concepts/buffer-sizing.md) |
| Borrowed view versus owned snapshot | [Flyweight vs whole struct](sbe/core-concepts/flyweight-vs-struct.md) |
| `with_conversion` versus `with_domain_type` | [with_conversion vs with_domain_type](sbe/configuration/conversion-vs-domain.md) |
| Wire order as named stages | [Wire order](sbe/core-concepts/wire-order-stages.md) |
| Cluster session, egress, chained decode, compatibility | [SessionBuilder](cluster/session-builder.md), [egress](cluster/egress-listeners.md), [chained decoding](cluster/chained-decoding.md), [compatibility](cluster/compatibility.md) |
| Node tuning and clocks | [HFT tuning](deploy/hft.md), [clocks](deploy/clocks.md) |

## Use the animations

The diagrams in the detail chapters show work and ownership step by step.
Use **Next** to inspect one transition, **Back** to compare it with the
previous state, or **Play** for the whole sequence, or drag the timeline
directly to a step. With focus inside a diagram, arrow keys step and Space
plays or pauses. Reduced-motion preferences turn movement off; the controls
still work. Each diagram has captions and an accompanying text explanation,
so its lesson also works without animation or JavaScript. Schematic widths
and illustrative byte counts are labelled; movement is not a timing
measurement.

## A first encode

```toml
[build-dependencies]
ergo-sbe = "0.1"

[dependencies]
ergo-sbe = "0.1"   # only for sbe_mod!
```

```rust,no_run
{{#include ../examples/heartbeat-encode.rs:staged_chaining}}
```

*(From `book/examples/heartbeat-encode.rs`, compiled against the feature-tour codec.)*

**[Set up →](sbe/getting-started/depend.md)** ·
**[Feature tour →](sbe/feature-tour.md)** ·
**[Coming from sbe-tool →](sbe/getting-started/from-sbe-tool.md)**

Nested groups use scoped closures, so you do not hand encoder ownership back
with `.parent()`:

```rust,no_run
{{#include ../../samples/sbe-feature-tour/src/lib.rs:encode_sample_car}}
```
*(Compiled and run in CI.)*

It is not a line-for-line port of sbe-tool. The generated API is meant to be
easier under Rust's borrow checker, safer at untrusted boundaries, and still
official-SBE on the wire for the shapes under test. Wire parity is tested by
the dual-encode suite (`sbe_tool_wire_parity_test`,
`sbe_tool_multi_schema_wire_parity_test`). The benchmarks also assert byte
parity before timing: [Benchmarks](sbe/benchmarks.md). Encode and decode of
the generated codecs do not allocate on the hot path
([allocation_count_test](https://github.com/mimran1980/ergon/blob/main/sbe/tests/allocation_count_test.rs)).

Hosts and Kubernetes: [Deployment](deploy/overview.md). Which clock to read:
[Clocks](deploy/clocks.md).

Rust 1.99+. Clone setup and checks:
[repository README](https://github.com/mimran1980/ergon/blob/main/README.md).
