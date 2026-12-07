# Using ergon-tune

Run `ergon-tune` on the node and in the pod, before deploying and again with
the application running. Fix every `WARN`, then rerun until none is left, and
gate CI or start-up with `--require`. Every command, flag and exit code below
is the `ergon-tune` binary's own (`tune/src/bin/ergon-tune.rs`); the check
catalogue is in [Host checks](overview.md).

## When to run

| when | where | why |
|---|---|---|
| before deploying | on the node | the boot line and NIC settings (T1, T2, N1) live on the node |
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

| flag | what it does |
|---|---|
| `--hot CPUS` | the busy-spinning CPUs (a list such as `2-7`); default: the node's isolated ones. Name them: without hot CPUs the per-CPU checks have nothing to check |
| `--nic NAME` or `--nic PCI` | adds T2, T6 and T20 for that NIC, and for an interface name T31 (runs `ethtool -S`) and T32; the first one is also K7's and K8's; repeatable. A value with two colons and a dot is a PCI address (`0000:00:06.0`), else an interface name (`ens6`) |
| `--family NAME` | the AWS instance family, `c7i`, `c7a`, `c8g` or `c9g` (size optional, `c7i.2xlarge`): adds T26, which checks the host's CPU layout and the `--hot` map against it |
| `--tcp` | the app sends latency-sensitive TCP: T21 warns instead of informing. Under `--root` T21 is `UNKNOWN`: the tree's `/proc/sys/net` need not be the application's network namespace |
| `--busy-poll` | sockets busy-poll: K5 asks for `CAP_NET_ADMIN` |
| `--component io\|md\|rt` | who runs on the hot CPUs, for T3's severity (default `md`) |
| `--root DIR` | check a tree mounted from the node (such as `/host`) instead of `/` |
| `--all` | also print the checks that passed |
| `--require` | exit 1 where `ERGON_HOST_CHECKS=require` would refuse a start |
| `--help`, `-h` | usage; exits 0 |

### Kubernetes

- **In the pod** the K checks run by themselves (they detect the pod). The pod
  sees its own cgroup and capabilities; each fix names whether it is in the pod
  spec or on the node.
- **The node's checks from inside a pod:** mount the node's `/` read-only at
  `/host` and use `--root /host`. Name the node's interface with `--nic`, not
  the pod's. T21, T29 and T31 are not checked this way: run them on the node,
  or in a `hostNetwork` pod without `--root`.
- **The pod's own network:** run without `--root` and name the pod's
  interface (`--nic eth0`): K8 warns when it is a veth.
- **Aeron's sizes:** T28 and T32 read `AERON_SOCKET_SO_RCVBUF`,
  `AERON_SOCKET_SO_SNDBUF` and `AERON_MTU_LENGTH` (T28 also
  `AERON_RCV_INITIAL_WINDOW_LENGTH`) from `ergon-tune`'s own
  environment: run it with the media driver's. A driver properties file is
  not read; an ok line says when a default was assumed.
- **Gate start-up:** run the same command with `--require` in an init container
  or CI job. In your own code, read `ERGON_HOST_CHECKS` through
  `HostCheckPolicy` (`off`, `on`/`warn`, `require`): `require` refuses a `WARN`
  and an unknown of a check that must prove something about this pod or
  process; an unknown of a subsystem the node may lack is reported and allowed
  through.

## Reading the output

Each line is a tagged finding; a `summary: N warnings, N info, N unknown, N ok`
line ends the report.

| tag | meaning | what to do |
|---|---|---|
| `ok` | passed, or does not apply here | nothing; printed only with `--all` |
| `info` | real but minor | fix when convenient |
| `WARN` | the setting costs latency | fix it; `--require` refuses |
| `UNKNOWN` | the data could not be read | never a warning; see [what it cannot see](#what-it-cannot-see) |

| exit code | meaning |
|---|---|
| 0 | reported (also `--help`) |
| 1 | `--require` and the report would refuse a start |
| 2 | usage error: unknown flag, missing value, bad `--component` |

## Privileges

| what | privilege |
|---|---|
| running the checks | none: they read `/sys` and `/proc`, NIC settings over unprivileged netlink, and NIC counters with `ethtool -S` (T31, ENA only; `ethtool` must be installed) |
| busy polling | the application needs `CAP_NET_ADMIN`; `--busy-poll` makes K5 warn when it is missing |
| real-time threads, `mlockall` | `CAP_SYS_NICE`, `CAP_IPC_LOCK` (K5, when a library caller declares them) |
| the fixes | root on the node; a pod cannot write `/sys`, so fixes are node settings or pod-spec settings |

## What it cannot see

| blind spot | effect |
|---|---|
| a pod's virtual interface (a veth has no device behind it) | the checks of the NIC itself are `UNKNOWN` in a pod, and K8 warns of the veth; run them on the node, or through `--root /host` for all but T31, which needs the node or a `hostNetwork` pod without `--root` |
| a pod without `hostNetwork` | T29 counts only the pod's own sockets; T32 reads the veth's MTU, not the node's NIC's |
| the network path | T32 reads only the interface's MTU |
| a channel URI, sizes set in code, or a driver properties file | T28 and T32 judge only the environment variables and Aeron's defaults |
| another network namespace through `--root` | T21, T29 and T31 are `UNKNOWN` |
| a virtio NIC's own interrupts (they belong to its parent PCI device) | T2 is `UNKNOWN` |
| the node's tasks from a pod's own PID namespace | T15 is `UNKNOWN` |
| a time daemon outside the pod's namespaces | T11 is `UNKNOWN` (the kernel's own clock state is still read) |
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
4. Put `ergon-tune --hot <cpus> --require` in CI or an init container, or
   `ERGON_HOST_CHECKS=require` in the application's start-up.
5. After every reboot, image change or NIC reset, run it again.
