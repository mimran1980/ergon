# Release gate

## Next release: 0.1.9, prepared and not published

| what | state |
|---|---|
| source | the chart, the plugin and the docs say 0.1.9. Nothing is pushed to GHCR yet: until then a `helm install` of 0.1.9 fails |
| changed since 0.1.8 | In a pod labelled `ergon.io/latency: hot`, only a container with a whole-CPU request is checked against the node. `cpu-partition` without `ergon.io/shared-millicpus` is refused (where the node allows the annotation opt-in, its annotation also counts). The [changelog](../../CHANGELOG.md) has the details |
| checked at this source (2026-12-30, arm64) | the unit, vet and static-build lane, the cgroup kernel lane, the chart lint and render, the kind e2e (23 of 23 steps, 0 failed), the lab probe's tests |
| verified on EKS | run `eks-20261230-190610` ([`lab/results/`](lab/results/eks-20261230-190610/)): two spot `c8g.xlarge`, Kubernetes 1.36, AL2023, kernel 6.18.65, containerd 2.3.7, runc 1.4.4. The image and the chart were built from this source, and the image came from the run's own registry, not GHCR. 86 checks, all passed (below) |
| measured | both benchmark rows that were open: a helper's wake-up wait and the cost of the pin ([BENCHMARKS.md](BENCHMARKS.md#eks-c8gxlarge-run-eks-20261230-190610)). Two maxima stay unexplained: reading the CPU variable on an idle node, 10.84 and 5.03 µs, a start-up cost. Section 6 asks for a cause for each maximum |
| not run at this source | x86-64 and SMT (last at 0.1.8), Azure |
| left to do | the owner's approval, and his waiver for the two unexplained maxima; then section 6 from step 4 |

What the EKS run checked, on each of its two nodes:

| item | result |
|---|---|
| install | the NRI socket, nodeadm's TOML merge, the kubelet drop-in merge, `/opt` writable, `system-node-critical` in `ergon-system`, both device plugins, the quiet-CPU boot unit |
| `ergon-cpus explain` | every check passes; the two SMT checks are SKIP on this machine |
| a hot pod with a fractional init container and helper beside a whole-CPU container (new in 0.1.9) | all three start; the whole-CPU one gets one isolated CPU and the shared one |
| `cpu-partition` without `ergon.io/shared-millicpus` (new in 0.1.9) | refused, with the reason |
| `ergon.io/shared-burst-cpus` (first time on EKS) | the pod starts on the shared CPU |
| NIC interrupts | the second interface came up with its interrupts on the shared CPU, as in 0.1.2, and [`irq-affinity.service`](../nri-latency-pods/node/irq-affinity.service) moved them to the IRQ CPU. An interface attached later came up on the IRQ CPU; one of its interrupts, put on the shared CPU by the test, was moved back |
| a NIC interrupt on the shared CPU | a whole-CPU hot container is refused, with an Event; a hot pod with no whole-CPU container starts; the refused one starts once the interrupt is back |
| admission policy, from the chart | denies all 14 bad examples and accepts the good one |

## Current release: 0.1.8

| what | value |
|---|---|
| image | `ghcr.io/mimran1980/ergon-shared-cpus:0.1.8` (and `:latest`, the same index digest) |
| image digest | index `sha256:78e9cfd4f3723dcf49d25745609363101879f506a77e26f3eb4fbf6f38ac095b` (amd64 `sha256:15f92786fadff6062046394011afba7d8300cf8002db41d6e79774758d6db608`, arm64 `sha256:80ca7235b3447617008a4a474dbec973d729b3b0a4c5bbd254e05a4111969d08`); the index carries the description, source and licence annotations |
| chart | `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` version `0.1.8`, appVersion `0.1.8` |
| chart digest | `sha256:152712dbc74e11dad275cd59fd7635d303a16ee4193b092ad32ce0ea4979f1d6` |
| source | `e314f9db`, Actions run [51943860202](https://github.com/mimran1980/ergon/actions/runs/51943860202) (helm lint and template; unit, vet and static build; push to GHCR) |
| `--version` (amd64, arm64) | `ergon-shared-cpus 0.1.8 e314f9db97c00920efbc480e47f9b7eeb1bf397b nri=v0.12.3` |
| checked | `helm show chart` of the OCI chart: version and appVersion `0.1.8`; `--version` pulled and run on amd64 and arm64 (2026-12-26); the pushed chart installed on a kind node (release step 8c, rc 0). At the 0.1.8 source: the unit, vet and static-build lane and the cgroup kernel lane, on arm64 and on x86-64; the chart lint and render; the kind e2e, 23 of 23 steps, 0 failed, on an x86 host with SMT and on arm64 without SMT. Graviton and EKS were not re-run at 0.1.8 (last at 0.1.6 and 0.1.2) |
| changed since 0.1.2 | 0.1.3: the `dpdk.ergon.io` NIC pair exports, Aeron's hugepage variables, and Aeron 1.54's cpuset-offsets name in `ergon-cpus`. 0.1.4: `ergon-cpus --ready-addr` (a readiness probe that also requires a `cpu-partition` pod's partition to be valid) and the opt-in SCHED_FIFO grant removed. 0.1.5: the NIC-pair variables are `ERGON_NIC_PAIR_ADDR_GATEWAY` and `ERGON_NIC_PAIR_PORT_IP_EAL`, from `ERGON_IO_FSTACK` and `ERGON_IO_SMOLTCP`. 0.1.6: the `ergon.io/shared-burst-cpus` resource (a pod reserves little and spreads over more shared CPUs; a second device plugin socket registers it). Hot-pod refusals are one line with every failed node check in fix order, and `ergon-cpus explain` runs every hot-node check on a node with PASS, FAIL or SKIP, what was observed, what was expected and the fix. Kubernetes Events (`ErgonSharedCpusRefused`, `ErgonSharedCpusWarned`) on a refused hot pod (chart `events.enabled`, default on, renders `--events`; an older image has no `--events`) and `hotContract.mode` `enforce` or `warn`. SMT-aware node-contract rows `smt-whole-cores` and `smt-full-pcpus-only`, SKIP without SMT, which read the kubelet's argv, `/configz` and its file with drop-ins; the chart passes the host paths of the kubelet file and drop-in directory as `--kubelet-config-host-path` and `--kubelet-config-dir-host-path`. A guide to the `ergon-tune` checks in the book, in the order to tune a node before the plugin goes on it. Up to 0.1.5 CPU placement and the hooks were unchanged; 0.1.6 adds the shared-burst resource, so the EKS lane and the benchmarks below, done at 0.1.2, do not cover it. 0.1.7: the fixes announced with ergon 0.1.45, `ptp: "off"` enforced and the PHC grant read-only among them. 0.1.8: the `dpdk.ergon.io` opt-in reads `ERGON_DPDK_SENDER_PCI`, `ERGON_DPDK_SENDER_IPV4_CIDR` and `ERGON_DPDK_SENDER_GATEWAY`, from `RUSTERON_DPDK_SENDER_*`, and its refusal names the `ergon.io/dpdk-ena-pair` resource, from `rusteron.io/dpdk-ena-pair`. No alias: upgrade the NIC device plugin at the same time. Nothing else in the plugin changed |
| verified on EKS (0.1.2) | AL2023 `c8g.xlarge` spot, Kubernetes 1.36, kernel 6.18.54, containerd 2.3.5, runc 1.4.3, the same plugin and chart source as published 0.1.2 (`85098f8b`), built from that source and pushed to the run's ECR (not the GHCR image), runs `eks-nri-20261025-070515` and `eks-nri-20261025-082023` ([`lab/results/`](lab/results/)): the NRI socket, nodeadm's TOML merge, the kubelet drop-in merge, `/opt` writable, `system-node-critical` in `ergon-system`, the device plugin, the quiet-CPU boot unit. Hot pods were refused while a late ENI's IRQs sat on the shared CPU (fail closed, as designed; `create refused ... reason node-contract` in the plugin log) |
| measured | the hot thread with helpers on the shared CPU (the checkout, on kind on one Azure Cobalt VM, THP `never` and the fair server off on the isolated CPUs): p50 0.02 µs, p99.99 0.03 µs, max 4.81 to 5.52 µs, 0 involuntary switches a 60 s rep; the hypervisor's floor 3.5 to 5.5 µs. Shared-CPU scaling as designed ([BENCHMARKS.md](BENCHMARKS.md)) |

EKS was not run for 0.1.3 to 0.1.8. Do not invent the figures of any
benchmark row still open below.

## 1. Code defects

All four are fixed. Each one could put a container on the wrong CPUs or
refuse one it should take.

| # | defect | where | state |
|---|---|---|---|
| 1 | `NicNumaNode` defaults to `0` | `internal/config/config.go` | **fixed.** `Parse()` sets `-1` (unknown). Four tests in `config_numa_test.go`: `TestParseNicNumaNodeUnknown`, `TestNicNumaNodeUnknownRefusesOnMultiNode`, `TestNicNumaNodeUnknownStillAnswersOnOneNode`, `TestNicNumaNodeKnownAnswersItsNode` |
| 2 | `CheckCoreLayout` only tests an exclusive CPU's siblings against the shared set | `internal/cpuset/cpuset.go` | **fixed.** Also refuses when a core's siblings sit outside exclusive ∪ shared, naming the unmanaged CPU. Doc comment says only exclusive cores are held to this: a shared core with an unmanaged sibling is fine. Tests `TestCheckCoreLayout` (3 new cases), `TestCheckCoreLayoutNamesTheUnmanagedSibling`, `TestCheckCoreLayoutLeavesSharedAlone` |
| 3 | `UpdateContainer` does not reconcile partition/reservation, and `Synchronize` can replay a stale widen | `internal/nriplugin/plugin.go` | **fixed.** Three things: the reservation follows the container (`hold` on a managed update, `release` when it stops being an exclusive integer-CPU container, `holdPresent` when its shared set is outside today's `sharedCpus`); a resize that makes the `cpu-partition` hooks stale is reported (`stale_partition`), because NRI cannot re-run a createRuntime hook; and the delayed re-widen copy is dropped for a container that has since been updated, stopped or removed (`touched` / `markTouched`). Five tests: `TestUpdateIneligibleReleasesTheReservation`, `TestUpdateRewidenKeepsTheReservation`, `TestUpdateResizeReportsStalePartition`, `TestSynchronizeResendIsNotReplayedAfterUpdate`, `TestSynchronizeResendIsNotReplayedAfterStop` |
| 4 | DaemonSet does not mount the host cgroup tree | `deploy/daemonset.yaml`, `charts/.../templates/daemonset.yaml` | **fixed.** Host cgroup v2 mounted read-only at `/sys/fs/cgroup` (the node's own path; the binary derives that cgroup root and the createRuntime hook matches it — it is not a YAML field). Read-only because the plugin never writes the host tree from inside the pod: the `cpu-partition` writes are `ergon-cpus`'s, and runc runs that hook on the node. Same mount in both manifests; `helm lint` and `helm template` pass |

Sign-off: each defect has a failing test first, then a fix, then the cgroup
kernel lane (`scripts/check-cgroup.sh`) and the kind e2e (`test/e2e.sh`)
green. All four have their unit evidence. On 2026-10-18 the whole tree passed
`scripts/check.sh` (gofmt, vet, `go test -race`, static amd64 and arm64, then
the cgroup kernel lane) and `test/e2e.sh` (18 steps, `fails: 0`, teardown
left no cluster, container, image or volume this run created).

Tests that place containers take whole cores: the defect-2 rule refuses an
exclusive core whose other SMT thread is unmanaged. The defect-3 tests call
`UpdateContainer` on the live container (`applyAdjustment` folds the create
adjustment in, as the runtime does), not on the create request.

## 2. Test coverage

| lane | command | state |
|---|---|---|
| unit, vet, static amd64+arm64 | `scripts/check.sh --local` | green 2026-12-30 at the 0.1.9 source on arm64; x86-64 last at 0.1.8 (2026-12-26) |
| cgroup kernel lane (real cgroup v2, partition a real kernel will accept) | `scripts/check-cgroup.sh` | green 2026-12-30 at the 0.1.9 source on arm64; x86-64 last at 0.1.8 (2026-12-26) |
| kind e2e, 23 steps | `test/e2e.sh` | green 2026-12-30 at the 0.1.9 source, `fails: 0`, on arm64 without SMT. On an x86 host with SMT last at 0.1.8 (2026-12-26) |
| EKS | a two-node EKS run | **verified** at the 0.1.9 source (run `eks-20261230-190610`, [above](#next-release-019-prepared-and-not-published)). Before that at 0.1.2, on both nodes of runs `eks-nri-20261025-070515` and `eks-nri-20261025-082023` ([`lab/results/`](lab/results/)): NRI socket (`ergon_shared_cpus_nri_connected 1`), nodeadm TOML merge (`containerd config dump` shows `default_validator enable = true`), kubelet drop-in merge (`--config-dir` on the kubelet; `ergon_shared_cpus_contract_ok 1` on node b, and on node a, where it was 0, a node-contract warning naming only the late ENI's IRQs, which the plugin checks only after the merged kubelet config passes), `/opt/ergon/bin/ergon-cpus` installed, `system-node-critical` Running in `ergon-system`, device plugin registered, `ergon-quiet-cpus.service` active with `--check` rc 0 |
| AKS | — | not supported (no NRI enablement, no `reservedSystemCPUs`) |
| CRI-O | — | not supported; use its own `shared_cpuset` |
| Bottlerocket | — | not supported |

## 3. Benchmarks

The README lists what is **not measured**. Every one of these is a release
blocker, because the claim of this plugin is that the exclusive CPUs stay
quiet. A figure without its max is not a result.

| claim | what must be measured | state |
|---|---|---|
| helpers on shared CPUs do not disturb the hot thread | hot-thread latency p50 / p90 / p99 / p99.9 / p99.99 / **max** with the plugin, helpers loaded | measured (run 20261024234841, [BENCHMARKS.md](BENCHMARKS.md)): p50 0.02 µs, p99.99 0.03 µs, max 4.81 to 5.52 µs over 3 reps, no interrupt on the spin's CPU during the spin; the gaps left have no guest event (the hypervisor) |
| the exclusive CPU takes no context switch | 0 involuntary switches of the hot thread a 60 s rep, every remaining max named | reached in steady state: 0 in each of 3 reps (run 20261024234841), with THP `never` and the fair server off. A traced rep at a systemd daily timer took 1 (40.60 µs, a block-device ioctl's `lru_add_drain_all`), named in its `trace-cpu3.md`: node events stay a risk, kept out of trading hours |
| a pod's helpers scale to its shared CPUs and idle near zero | per-CPU busy time, cgroup usage and throttling at 100 and 1,001 millicpus, idle, and two pods on one shared CPU | measured (run 20261024230400 `scale.md`): 0.99 cores at 100 millicpus, 1.99 at 1,001, 0.04 idle, 0.33 : 0.66 by `cpu.weight` on one shared CPU, `nr_throttled` 0 |
| a wake-up on a shared CPU can wait milliseconds under node load | distribution of that wait under a load the node is meant to carry | measured (run `eks-20261230-190610`): p50 2.5 to 6.5 µs, max 5.07 ms idle, 9.72 ms under another pod's load, 21.17 ms under the pod's own helpers. The causes come from a traced repetition of each row |
| the CPU env and the pin do not cost the hot path | cost of `pin_isolated` and of reading `ERGON_*` | measured (run `eks-20261230-190610`), a start-up cost, once a thread: the pin 5.6 to 10.2 µs at p50 and 47.29 µs at most, reading `ERGON_ISOLATED_CPUS` under 1 µs at p50, 10.84 µs at most on an idle CPU and 3.03 ms once on a busy one |
| capacity accounting is honest | scheduler sees `len(sharedCpus) x 1000 x oversubscription`, and a pod that asks for more is refused | covered by unit tests; on the lab node allocatable 2000 and a pod asking 2,100 stayed Pending (run 20261024230400 `scale/accounting.txt`) |
| the layout refusal fires | a split core is named and refused, with the core id | on an SMT x86 host (`c7i.4xlarge`, kind, 2026-12-24) a one-CPU pod from a kubelet without `full-pcpus-only` is refused: `core 3,11 is not its own: CPU 3 is exclusive and CPU 11 is neither exclusive nor shared`, the siblings sysfs lists (`test/e2e.sh` step 21) |

"Covered by all scenarios" means: a split core, an unknown NUMA node, a
missing `thread_siblings_list`, an incomplete topology, a kubelet restart
with the plugin up and with it down, a hand-set `ERGON_*` env, an ineligible
quota or shares, an in-place resize, an exec probe, a `cpu-partition`
opt-in on a kernel without `cpuset.cpus.exclusive`, and a pod outside the
namespace allowlist. Each has a test or a documented refusal.

## 4. Docs

| item | state |
|---|---|
| README status names the released tag and this gate | done |
| README `## Related projects` credits CRI-O, `mixed-cpu-node-plugin`, `dra-driver-cpu` #103/#149/#305, `nri-plugins` and `nri-cpuset-partition`, does not claim novelty and does not criticise their work | done |
| README `## Did the isolation actually hold?` is the IRQ-leak check (probe and socket on one exclusive CPU) | done |
| book install runbook (`book/src/deploy/shared-cpus.md`) names the released tag | done |
| contract (resource name, annotation keys, env names) | stated in the README; changes go in the repo `CHANGELOG.md` |
| `--version` prints version, git describe and NRI module version | done |

## 5. Claims

Nothing published may claim this idea is new or criticise another project's
work: credit them and let readers choose. The README `## Related projects`
section is the standing wording; keep it in step with these projects:

| project | watch |
|---|---|
| [kubernetes-sigs/dra-driver-cpu](https://github.com/kubernetes-sigs/dra-driver-cpu) | [#103](https://github.com/kubernetes-sigs/dra-driver-cpu/issues/103), [#149](https://github.com/kubernetes-sigs/dra-driver-cpu/pull/149), [#305](https://github.com/kubernetes-sigs/dra-driver-cpu/issues/305). When mixed allocation merges, this tree's reason to exist narrows to the containerd-now path and the quant-facing API |
| [cri-o/cri-o](https://github.com/cri-o/cri-o) | `shared_cpuset` is the production reference. Ours must not be described as more mature than it |
| [containers/nri-plugins](https://github.com/containers/nri-plugins) | the heavyweight alternative. Do not grow this tree towards it (IRQ, governors, pool trees) |

Do not claim SBE wire compatibility, latency numbers or "loss-free" in this
tree without a measured `BENCHMARKS.md` beside this file. Unmeasured is
written "not measured", never invented.

## 6. How to publish

A benchmark row still open blocks a tag, unless the owner waives it for that
tag. On 2026-12-24 the owner waived two rows for 0.1.7, the wake-up wait on a
shared CPU and the cost of the pin and the CPU env: 0.1.7 carries the
`ptp: "off"` security fix, and neither row concerns that change. On 2026-12-26
the owner waived the same two rows and the EKS run for 0.1.8, which only renames
three variables and a resource. Both rows and the EKS run were done for 0.1.9;
two maxima of the second row have no cause yet (top of this page).

Order for a tag:

1. Keep sections 1 and 2 green.
2. Run the benchmarks in section 3 and put the numbers in a
   `BENCHMARKS.md` next to this file, each latency with its max and each max
   traced to a cause.
3. Rewrite the README `## Status` table and the book runbook to name the
   released tag.
4. Run `.github/workflows/nri-shared-cpus-publish.yml` with the tag you want
   and `publish: publish`. That one run builds both platforms, lints the
   chart, and pushes the image and the chart. Its first step refuses to
   continue unless the input reads exactly `publish`, so a typo fails the
   run instead of quietly doing nothing.
5. Verify the push: pull `ghcr.io/mimran1980/ergon-shared-cpus:<tag>` on
   both amd64 and arm64, run `--version`, and `helm install` the pushed
   chart on a test cluster.

The workflow packages the chart at the `tag` input as both version and
appVersion and pushes the image at that tag.

Image and chart names, in one place:

| what | value |
|---|---|
| image | `ghcr.io/mimran1980/ergon-shared-cpus` |
| chart | `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` |
| platforms | `linux/amd64`, `linux/arm64` |
| tags on release | the version tag, and `latest` |
| licence | Apache-2.0 |
