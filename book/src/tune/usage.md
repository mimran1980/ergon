# Using ergon-tune

Run `ergon-tune` on the node and in the pod, before deploying and again with
the application running. Fix every `WARN`, then rerun until none is left, and
gate the node or CI with `--require`. What each check means:
[Host checks](overview.md#what-it-checks).

## When to run

T numbers identify host or process checks, K numbers pod checks and N numbers
network checks. A NIC is a network card. ENA is the AWS adapter. An IRQ is an
interrupt. `--hot` names the CPUs running the busy loops.

| when | where | why |
|---|---|---|
| before deploying | on the node | the boot line and the NIC's interrupts (T1, T2) live on the node |
| at every pod's start-up | inside the pod | K1–K8 read the pod's own cgroup, capabilities and NIC |
| with the application running | node and pod | name the CPUs your pinned threads use with `--hot`; T9's throttling counters grow only under load, and T15's task scan sees who runs on the hot CPUs when you check |
| after every reboot or new image | on the node | runtime fixes (`sysctl -w`, `echo` into `/sys`, `ethtool`) are gone; the checks cannot tell which settings persist |
| after every NIC reset | on the node | ENA re-places each queue's IRQ (T2) and turns adaptive moderation back on (N1) |

## Commands

```sh
cargo install ergon-tune

ergon-tune --hot 2-7 --nic ens6 --tcp                # on the node
ergon-tune --root /host --hot 2-7 --require          # a pod with the node's / at /host
ergon-tune --hot 2-7 --family c7i --busy-poll --all  # AWS c7i, busy-polling sockets, verbose
```

Choose flags for the workload you run. `CPUS` is a list of logical CPU ids,
`PCI` a device address and `DIR` a directory. `--tcp` and `--busy-poll` describe
what the app already does. The [check ids](overview.md#what-it-checks) link each
flag to its findings.

| flag | what it does |
|---|---|
| `--hot CPUS` | the busy-spinning CPUs (a list such as `2-7`); default: the node's isolated ones. Name them: without hot CPUs the per-CPU checks have nothing to check |
| `--nic NAME` or `--nic PCI` | adds T2, T6 and T20 for that NIC, and for an interface name T31 (runs `ethtool -S`), T32 and the NIC's moderation (N1, N5, N6); the first one is also K7's and K8's; repeatable. A value with two colons and a dot is a PCI address (`0000:00:06.0`), else an interface name (`ens6`) |
| `--family NAME` | the AWS instance family, such as `c7i` or `m8g` (size optional, `c7i.2xlarge`): adds T26, which checks the host's instance type, CPU layout and the `--hot` map against it |
| `--sockets CPUS` | the hot CPUs whose loops read or write kernel sockets: T1 reports a missing `nohz_full` there as info, because it makes each system call dearer |
| `--tcp` | the app sends latency-sensitive TCP. T21 and T33 warn when their settings are enabled. Without this flag, they report info. Under `--root`, both are `UNKNOWN` because the tree's `/proc/sys/net` may refer to a different network namespace. |
| `--busy-poll` | sockets set `SO_BUSY_POLL`: K5 asks for `CAP_NET_ADMIN`. Without it, `--sockets` or a kernel `--nic` adds T39 (`net.core.busy_read`) |
| `--component io\|md\|rt` | select network I/O (`io`), an Aeron media driver (`md`, default) or the application loop (`rt`). Automatic huge pages (T3) give info for `io` and a warning for the others |
| `--shared-stops` | adds T37: spins on the first two hot CPUs for a second and reports stops they share. Run it only while nothing else runs there. Under `--root` it is `UNKNOWN`. |
| `--steal-probe SECONDS` | adds T38: spins on every hot CPU for that long and warns when the hypervisor takes time meanwhile. Give it 60. Run it only while nothing else runs there. Under `--root` it is `UNKNOWN`. |
| `--root DIR` | check a tree mounted from the node (such as `/host`) instead of `/`. T9 is not checked there (it reads its own process's quota, so your program checks that at start), nor are T21, T29, T31, T33, N1, N5 and N6, which belong to a network namespace |
| `--all` | also print the checks that passed |
| `--require` | exit 1 where `ERGON_HOST_CHECKS=require` would refuse a start, or when there are no hot CPUs to check |
| `--help`, `-h` | usage; exits 0 |

### What the command does not run

These need something only your process knows, or belong to one NIC driver or caller.
[Call them yourself](overview.md#call-them-yourself):

- N2 to N4: the NIC's deferred interrupts, virtual function and ring;
- T4, T22 and T23: Aeron's directory and variables;
- T7 outside a pod: the loop thread's scheduling policy;
- T11: time sync;
- T19: page faults of a running thread;
- T24: a DPDK NIC pair;
- T27: your listen ports.

### Kubernetes

- **In the pod** the K checks run by themselves (they detect the pod). The pod
  sees its own cgroup and capabilities; each fix names whether it is in the pod
  spec or on the node.
- **The node's checks from inside a pod:** mount the node's `/` read-only at
  `/host` and use `--root /host`. Name the node's interface with `--nic`, not
  the pod's. T21, T29, T31, T33, N1, N5 and N6 are not checked this way: run them on the node,
  or in a `hostNetwork` pod without `--root`.
- **The pod's own network:** run without `--root` and name the pod's
  interface (`--nic eth0`): K8 warns when it is a veth.
- **Aeron's sizes:** T28 and T32 read `AERON_SOCKET_SO_RCVBUF`,
  `AERON_SOCKET_SO_SNDBUF` and `AERON_MTU_LENGTH` (T28 also
  `AERON_RCV_INITIAL_WINDOW_LENGTH`) from `ergon-tune`'s own
  environment: run it with the media driver's. A driver properties file is
  not read; an ok line says when a default was assumed.
- **Gate the node:** use `--require` on the node, or with `--root /host` in an
  init container or CI job.
- **Not in the pod itself:** there `--require` refuses unless K1 and K2 are
  proven, and an ordinary pod, a shared-CPU pod and an init container cannot
  prove them ([why](overview.md#where-the-checks-run)). Run it without
  `--require`, and in your own code refuse on a finding whose `is_warning()` is
  true.
- **In your own code**, `HostCheckPolicy` reads `ERGON_HOST_CHECKS` (`off`,
  `on`/`warn`, `require`): `require` refuses a `WARN` and an unknown of a check
  that must prove something about this pod or process; an unknown of a
  subsystem the node may lack is reported and allowed through.

## Reading the output

Each line is a tagged finding; a `summary: N warnings, N info, N unknown, N ok`
line ends the report.

| tag | meaning | what to do |
|---|---|---|
| `ok` | passed, or does not apply here | nothing; printed only with `--all` |
| `info` | real but minor | fix when convenient |
| `WARN` | the check found a risk to latency | fix it; `--require` refuses |
| `UNKNOWN` | the data could not be read | check visibility. A required proof can still block startup. See [what it cannot see](#what-it-cannot-see) |

Use the process status to gate startup only with `--require`. It refuses a
warning, a missing required proof or an empty hot CPU set. Otherwise exit 0 can
include warnings. See [which unknowns block
startup](overview.md#where-the-checks-run).

| exit code | meaning |
|---|---|
| 0 | reported (also `--help`) |
| 1 | `--require` and the report would refuse a start |
| 2 | usage error: unknown flag, missing value, bad `--component` |

## Privileges

Separate permission to inspect a setting from permission to use it.
`CAP_NET_ADMIN` covers network administration, `CAP_SYS_NICE` scheduling and
`CAP_IPC_LOCK` locking memory. `--busy-poll` checks the application's stated
need.

| what | privilege |
|---|---|
| running the checks | none: they read `/sys` and `/proc`, and NIC counters with `ethtool -S` (T31, ENA only; `ethtool` must be installed) |
| busy polling | the application needs `CAP_NET_ADMIN`; `--busy-poll` makes K5 warn when it is missing |
| real-time threads, `mlockall` | `CAP_SYS_NICE`, `CAP_IPC_LOCK` (K5, when a library caller declares them) |
| the fixes | root on the node; a pod cannot write `/sys`, so fixes are node settings or pod-spec settings |

## What it cannot see

`UNKNOWN` means there was no verdict. A veth is a virtual Ethernet link. MTU is
the largest packet size for one interface, in bytes. A network namespace limits
which interfaces and sockets are visible. A PID namespace limits which processes
are visible. Use the [check list](overview.md#what-it-checks) for each id.

| blind spot | effect |
|---|---|
| a pod's virtual interface (a veth has no device behind it) | the checks of the NIC itself are `UNKNOWN` in a pod, and K8 warns of the veth; run them on the node, or through `--root /host` for all but T31, N1, N5 and N6, which need the node or a `hostNetwork` pod without `--root` |
| a pod without `hostNetwork` | T29 counts only the pod's own sockets; T32 reads the veth's MTU, not the node's NIC's |
| the network path | T32 reads only the interface's MTU |
| a channel URI, sizes set in code, or a driver properties file | T28 and T32 judge only the environment variables and Aeron's defaults |
| another network namespace through `--root` | T21, T29, T31, T33, N1, N5 and N6 are `UNKNOWN` |
| a virtio NIC's own interrupts (they belong to its parent PCI device) | T2 is `UNKNOWN` |
| the node's tasks from a pod's own PID namespace | T15 is `UNKNOWN` |
| a time daemon outside the pod's namespaces | T11, which only a library caller runs, is `UNKNOWN` (the kernel's own clock state is still read) |
| BPF programs as an unprivileged reader | T16 is `UNKNOWN` |
| anything but Linux (macOS) | the checks that read `/sys` and `/proc` are `UNKNOWN` ("only Linux has them"); per-CPU checks pass only because there is no hot CPU to check |

## Worked sequence: run, fix, rerun

```sh
ergon-tune --hot 2-7 --nic ens6 --family c7i --tcp --busy-poll --all
```

1. Read the `WARN` lines. Each carries the fix for this host, with its real CPU
   lists and IRQ numbers.
2. Apply each fix (node or pod spec), then rerun the same command.
3. Repeat until the summary shows no warnings. `info` and `UNKNOWN` may remain;
   read them.
4. Put `ergon-tune --hot <cpus> --require` in CI or in the node's start-up, or
   `ergon-tune --root /host --hot <cpus> --require` in an init container.
5. After every reboot, image change or NIC reset, run it again.
