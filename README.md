# ergon

[![Crates.io](https://img.shields.io/crates/v/ergo-sbe)](https://crates.io/crates/ergo-sbe)
[![CI](https://github.com/mimran1980/ergon/actions/workflows/ci.yml/badge.svg)](https://github.com/mimran1980/ergon/actions/workflows/ci.yml)
[![API Docs](https://docs.rs/ergo-sbe/badge.svg)](https://docs.rs/ergo-sbe/)
[![Book](https://img.shields.io/badge/book-mimran1980.github.io%2Fergon-blue)](https://mimran1980.github.io/ergon/)

Rust crates for low-latency trading: an SBE codec generator, an Aeron Cluster
client and host checks, plus Kubernetes node setup for latency pods. 0.x
alpha, not production-ready: any release may break the API, with no
deprecation period; [CHANGELOG.md](CHANGELOG.md) lists each break.
Exit criteria: [Road to 1.0](https://mimran1980.github.io/ergon/project/road-to-1.0.html).

> **AI assistance.** This repository was developed with heavy AI assistance.
> Process notes for `ergo-sbe`:
> [AI assistance disclosure](https://mimran1980.github.io/ergon/project/ai-assistance.html).

## Kubernetes: shared CPUs for latency pods

| Package | Get it |
|---|---|
| Helm chart | `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` version `0.1.7` |
| Image (amd64, arm64) | `docker pull ghcr.io/mimran1980/ergon-shared-cpus:0.1.7` |

```sh
helm install ergon-shared-cpus oci://ghcr.io/mimran1980/charts/ergon-shared-cpus \
  --version 0.1.7 -n ergon-system --create-namespace \
  --set-string config.sharedCpus=0 \
  --set hostContract.kubeletConfig.enabled=true \
  --set hostContract.sys.enabled=true \
  --set hostContract.proc.enabled=true
```

A Guaranteed pod gets its exclusive CPUs plus the node's shared housekeeping
CPUs, and every new thread starts on the shared ones, so the busy-spin loop
keeps its core. The `hostContract` flags let the plugin check a pod
labelled `ergon.io/latency: hot` against the node (isolated exclusive CPUs,
static CPU manager, NIC IRQs on the IRQ CPUs only). Run on kind on one Azure
Cobalt VM, with THP `never` and the fair server off on the isolated CPUs:
the hot thread with helpers on the shared CPU held p50 0.02 µs, p99.99
0.03 µs, max 4.81 to 5.52 µs, 0 involuntary switches a minute; 3.5 to
5.5 µs is the hypervisor's floor. Node events (systemd timers, pod starts,
logins) still reach isolated CPUs
([benchmarks](k8s/nri-shared-cpus/BENCHMARKS.md)). The install is verified on EKS
AL2023; a helper's wake-up wait on the shared CPU is measured there.

- Node setup, install, configuration: [k8s/nri-shared-cpus](k8s/nri-shared-cpus/README.md).
- Node and pod tuning, each setting marked measured or not, with copy-paste
  blocks: [Kubernetes HFT tuning](https://mimran1980.github.io/ergon/deploy/hft.html).

## Crates

| Path | Crate | What it is |
|---|---|---|
| [`sbe/`](sbe/) | `ergo-sbe` | Generates Rust codecs from SBE schema XML in `build.rs` |
| [`cluster/`](cluster/) | `ergo-aeron-cluster` | Aeron Cluster client. Experimental, not a production substitute |
| [`tune/`](tune/) | `ergon-tune` | Reads the host's low-latency settings and reports findings; changes nothing |
| [`sbe/inspect/`](sbe/inspect/) | `ergo-sbe-inspect` | Decodes SBE bytes at run time with no compile step; the `sbe-inspect` pipe filter |
| [`aeron-tools/`](aeron-tools/) | `ergo-aeron-tools` | `ergo-aeron-tools`: an Aeron media driver's counters, streams, errors, loss and messages, and an Aeron Archive's recordings, in a terminal or a pipe |
| [`k8s/nri-shared-cpus`](k8s/nri-shared-cpus/README.md) | Helm chart | Gives a pod its exclusive CPUs plus the node's shared CPUs |
| [`k8s/nri-latency-pods`](k8s/nri-latency-pods/) | node and admission setup | Node tuning, an admission policy and pod annotations for latency pods (EKS AL2023) |
| [`k8s/ergo-aeron-tools`](k8s/ergo-aeron-tools/) | image, DaemonSet, `kubectl` plugin | `ergo-aeron-tools` on a Kubernetes node's media driver, read-only ([book](https://mimran1980.github.io/ergon/ergo-aeron-tools/kubernetes.html)) |

Unpublished support: `sbe/benchmarks`, `sbe/inspect/oracle`,
`cluster-test-harness` and the sample crates in
[`samples/`](samples/README.md). Not released yet:
[`cpus/`](cpus/) (`ergo-cpus`), which reads a shared-CPUs pod's CPU lists and
pins threads by index.

To watch `ergo-aeron-tools` on live SBE traffic from a checkout:
[`just run-sample`](samples/README.md#watch-it-live-just-run-sample), or
`just run-sample archive`.

Start with `ergo-sbe`. Add another crate only for a need you have. Which one
does what, and how to call it: the
[book introduction](https://mimran1980.github.io/ergon/).

Upgrading `ergo-sbe` from 0.1.46: [what changed and what to do](https://mimran1980.github.io/ergon/sbe/whats-new.html).

## Set up

Rust 1.99 or newer. The SBE upstream is a submodule; the Aeron jars are
downloaded from Maven Central, checked against `.upstream-pins`:

```sh
git submodule update --init --recursive
just policy
just check-products
just test        # full suite; fetches the Aeron Java jars
```

Every check and what CI runs: [CONTRIBUTING.md](CONTRIBUTING.md).

## Project rules

- Official SBE wire compatibility takes priority over API convenience.
- Maintained hot paths are compared with sbe-tool output on equal work
  ([method](sbe/BENCHMARKS.md)). Treat a surprising ratio as a benchmark
  defect first.
- Checked entry points report malformed input rather than return default,
  empty or lossy values.
- The cluster crate is a client only: no consensus module, service container,
  archive or admin tool.

## Documentation

- [Book](https://mimran1980.github.io/ergon/): guides for every crate and
  deployment
- API: [ergo-sbe](https://docs.rs/ergo-sbe/),
  [ergo-aeron-cluster](https://docs.rs/ergo-aeron-cluster/),
  [ergon-tune](https://docs.rs/ergon-tune/),
  [ergo-sbe-inspect](https://docs.rs/ergo-sbe-inspect/),
  [ergo-aeron-tools](https://docs.rs/ergo-aeron-tools/)
- [CHANGELOG.md](CHANGELOG.md), [SECURITY.md](SECURITY.md)

Apache-2.0.
