//! `ergon-tune`: runs ergon-tune's host checks on this node (or the tree
//! `--root` names) and prints every finding with its fix, so a node or pod
//! can be checked before anything is deployed on it.
//!
//! ```text
//! ergon-tune [--hot CPUS] [--nic NAME|PCI]... [--family NAME]
//!            [--sockets CPUS] [--tcp] [--busy-poll] [--component io|md|rt]
//!            [--shared-stops] [--steal-probe SECONDS] [--root DIR] [--all] [--require]
//! ```
//!
//! - `--hot`: the busy-spinning CPUs (default: the node's isolated ones).
//!   T13 also checks all isolated CPUs. T34 checks only isolated CPUs.
//! - `--nic`: a data NIC, a kernel interface (`ens6`) or a DPDK port's PCI
//!   address (`0000:00:06.0`); adds T2, T6 and T20, and for an interface T31
//!   (which runs `ethtool -S`), T32, and with feature `nic` (on by default)
//!   N1, N5 and N6; the first one is K8's. Repeatable.
//! - `--family`: the instance family (`c7i`, `m8g`); adds T26.
//! - `--sockets`: the hot CPUs whose loops read or write kernel sockets. T1
//!   reports a missing `nohz_full` there as info, because it makes each system
//!   call dearer.
//! - `--tcp`: the app sends latency-sensitive TCP. T21 and T33 warn when
//!   their settings are enabled. Without this flag, they report info.
//!   Under `--root`, both are unknown because the tree's `/proc/sys/net`
//!   may refer to a different network namespace.
//! - `--busy-poll`: sockets set `SO_BUSY_POLL` (K5 asks for `CAP_NET_ADMIN`).
//!   Without it, `--sockets` or a kernel `--nic` adds T39.
//! - `--component`: who runs on the hot CPUs, for T3's severity (default md).
//! - `--shared-stops`: adds T37, which spins on the first two hot CPUs for a
//!   second. Only while nothing else runs there.
//! - `--steal-probe`: adds T38, which spins on every hot CPU for that many
//!   seconds and warns when the hypervisor takes time meanwhile. Give it 60.
//!   Only while nothing else runs there.
//! - `--root`: check a tree mounted from a node (`/host`), not `/`.
//! - `--all`: print the checks that passed too.
//! - `--require`: exit 1 when a start under `ERGON_HOST_CHECKS=require`
//!   would refuse, or when there are no hot CPUs to check.
//!
//! Under `--root`, T9 is not run (`/proc/self` there is this process, not an
//! app's), nor are T21, T29, T31, T33, N1, N5 and N6: a mounted tree's `/proc/sys/net` and
//! `/proc/net` answer for this process's network namespace, a captured one's
//! for the one it was captured in, and `ethtool` never reads a tree.
//!
//! T28 and T32 read `AERON_SOCKET_SO_RCVBUF`, `AERON_SOCKET_SO_SNDBUF`,
//! `AERON_RCV_INITIAL_WINDOW_LENGTH` and `AERON_MTU_LENGTH` from this
//! process's environment: run with the media driver's.
//!
//! Exit status: 0 reported, 1 refused (`--require`), 2 usage.

use std::process::ExitCode;
use std::time::Duration;

use ergon_tune::{
    Component, CpuSet, Finding, Host, HostCheckPolicy, HotSet, Needs, Nic, Role, Severity, Status,
    Thread, isolated_cpus, k8s_checks, t1_isolation, t2_nic_irqs, t3_thp, t5_numa_balancing,
    t6_nic_node, t8_smt_siblings, t9_cpu_quota, t10_smt_on, t12_clocksource, t13_workqueue_cpumask,
    t14_compaction, t15_host_tasks, t16_instrumentation, t17_ksm, t18_steal, t20_irq_idle,
    t21_tcp_autocorking, t25_frequency, t26_family_layout, t28_socket_buffers,
    t29_udp_rcvbuf_errors, t30_irqbalance, t31_ena_allowance, t32_mtu,
    t33_tcp_slow_start_after_idle, t34_fair_server, t35_stat_interval, t36_host_stalls,
    t37_shared_stops, t38_busy_steal, t39_busy_poll, t40_swap, t41_mce_poll,
};
#[cfg(feature = "nic")]
use ergon_tune::{EthtoolCache, n1_adaptive_rx, n5_irq_headroom, n6_fixed_rx_delay};

const USAGE: &str = "usage: ergon-tune [--hot CPUS] [--nic NAME|PCI]... [--family NAME] \
                     [--sockets CPUS] [--tcp] [--busy-poll] [--component io|md|rt] \
                     [--shared-stops] [--steal-probe SECONDS] [--root DIR] [--all] [--require]";

#[allow(clippy::struct_excessive_bools)] // independent switches from the command line
struct Args {
    hot: Option<CpuSet>,
    nics: Vec<Nic>,
    family: Option<String>,
    sockets: CpuSet,
    tcp: bool,
    busy_poll: bool,
    shared_stops: bool,
    steal_probe: Option<Duration>,
    component: Component,
    root: Option<String>,
    all: bool,
    require: bool,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        hot: None,
        nics: Vec::new(),
        family: None,
        sockets: CpuSet::new(),
        tcp: false,
        busy_poll: false,
        shared_stops: false,
        steal_probe: None,
        component: Component::Md,
        root: None,
        all: false,
        require: false,
    };
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--hot" => {
                let v = value("--hot")?;
                a.hot = Some(CpuSet::parse_list(&v).map_err(|e| format!("--hot {v}: {e}"))?);
            }
            "--nic" => {
                let v = value("--nic")?;
                // A PCI address is domain:bus:device.function.
                a.nics
                    .push(if v.matches(':').count() == 2 && v.contains('.') {
                        Nic::Pci(v)
                    } else {
                        Nic::Interface(v)
                    });
            }
            "--family" => a.family = Some(value("--family")?),
            "--component" => {
                a.component = match value("--component")?.as_str() {
                    "io" => Component::Io,
                    "md" => Component::Md,
                    "rt" => Component::Rt,
                    other => return Err(format!("--component {other}: io, md or rt")),
                };
            }
            "--root" => a.root = Some(value("--root")?),
            "--sockets" => {
                let v = value("--sockets")?;
                a.sockets = CpuSet::parse_list(&v).map_err(|e| format!("--sockets {v}: {e}"))?;
            }
            "--tcp" => a.tcp = true,
            "--busy-poll" => a.busy_poll = true,
            "--shared-stops" => a.shared_stops = true,
            "--steal-probe" => {
                let v = value("--steal-probe")?;
                let seconds = v
                    .parse()
                    .ok()
                    .filter(|&s| s > 0)
                    .ok_or_else(|| format!("--steal-probe {v}: a whole number of seconds"))?;
                a.steal_probe = Some(Duration::from_secs(seconds));
            }
            "--all" => a.all = true,
            "--require" => a.require = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

/// TCP sysctls under `--root`: `<root>/proc/sys/net/ipv4` need not be the
/// application's. A mounted procfs answers for the reader's network
/// namespace; a captured tree for the one it was captured in.
fn tcp_sysctl_not_checked(id: &'static str, message: &str) -> Finding {
    Finding {
        id,
        severity: Severity::Info,
        status: Status::Unknown(
            "/proc/sys/net there need not be the application's network namespace (a mounted \
             procfs answers for ergon-tune's own, a captured tree for the one it was captured \
             in): run it without --root in the namespace the application sends from"
                .to_owned(),
        ),
        message: message.to_owned(),
        evidence: "network_namespaces(7) (files under /proc/sys/net are per network namespace)",
    }
}

/// T9 under `--root`: `<root>/proc/self/cgroup` is this process's cgroup as
/// the mounted procfs sees it (with a private cgroup namespace, `0::/`, which
/// then reads the node's root cgroup), never an app's. Say so rather than
/// report a quota-free ok.
fn t9_not_checked() -> Finding {
    Finding {
        id: "T9",
        severity: Severity::Info,
        status: Status::Finding,
        message: "CPU quota not checked under --root: /proc/self is ergon-tune's own process, \
                  not an app's. The app checks its own quota at start (ERGON_HOST_CHECKS), or \
                  run ergon-tune in the app's container"
            .to_owned(),
        evidence: "Linux Documentation/admin-guide/cgroup-v2.rst (cgroup namespaces, /proc/<pid>/cgroup)",
    }
}

/// T29 under `--root`: `<root>/proc/net` need not be the namespace to check.
/// It links to `self/net`, so a mounted procfs answers for the reader's; a
/// captured tree for the one it was captured in.
fn t29_not_checked() -> Finding {
    Finding {
        id: "T29",
        severity: Severity::Info,
        status: Status::Unknown(
            "/proc/net there need not be the network namespace to check (a mounted procfs \
             answers for ergon-tune's own, a captured tree for the one it was captured in): run \
             it without --root in that namespace"
                .to_owned(),
        ),
        message: "UDP receive-buffer errors not checked under --root".to_owned(),
        evidence: "Linux proc(5) (/proc/net is a link to self/net)",
    }
}

/// T31 under `--root`: `ethtool` asks the kernel, never the tree, so its
/// answer is not the mounted node's nor the captured one's.
fn t31_not_checked() -> Finding {
    Finding {
        id: "T31",
        severity: Severity::Info,
        status: Status::Unknown(
            "ethtool answers for ergon-tune's own network namespace, not for a mounted or \
             captured tree: run it without --root where the interface is"
                .to_owned(),
        ),
        message: "ENA allowances not checked under --root".to_owned(),
        evidence: "ethtool(8) (it asks the running kernel); network_namespaces(7)",
    }
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// `ethtool -S interface`'s output, in this process's network namespace.
fn ethtool_stats(interface: &str) -> Result<String, String> {
    let out = std::process::Command::new("ethtool")
        .args(["-S", interface])
        .output()
        .map_err(|e| format!("cannot run ethtool: {e}"))?;
    if !out.status.success() {
        return Err(format!("ethtool -S {interface}: {}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn findings(host: &Host, a: &Args, spin: &HotSet) -> Vec<Finding> {
    let mut f = Vec::new();
    f.extend(t1_isolation(host, spin));
    f.extend(t8_smt_siblings(host, spin));
    f.push(t10_smt_on(host));
    f.extend(t3_thp(host, a.component));
    f.push(t5_numa_balancing(host));
    f.push(if host.is_live() {
        t9_cpu_quota(host)
    } else {
        t9_not_checked()
    });
    f.push(t12_clocksource(host));
    f.push(t13_workqueue_cpumask(host, spin));
    f.push(t14_compaction(host));
    f.push(t15_host_tasks(host, spin));
    f.push(t16_instrumentation(host));
    f.push(t17_ksm(host));
    f.push(t18_steal(host, spin));
    f.extend(t34_fair_server(host));
    f.push(t35_stat_interval(host));
    f.extend(t36_host_stalls(host, spin));
    f.push(t40_swap(host));
    f.push(t41_mce_poll(host));
    // For a kernel socket path only, and not one whose sockets set
    // SO_BUSY_POLL themselves (`--busy-poll`).
    let kernel_sockets =
        !a.sockets.is_empty() || a.nics.iter().any(|n| matches!(n, Nic::Interface(_)));
    if kernel_sockets && !a.busy_poll {
        f.push(t39_busy_poll(host));
    }
    if a.shared_stops {
        f.push(t37_shared_stops(host, spin));
    }
    if let Some(spin_for) = a.steal_probe {
        f.push(t38_busy_steal(host, spin, spin_for));
    }
    f.push(if host.is_live() {
        t21_tcp_autocorking(host, a.tcp)
    } else {
        tcp_sysctl_not_checked("T21", "TCP autocorking not checked under --root")
    });
    f.push(if host.is_live() {
        t33_tcp_slow_start_after_idle(host, a.tcp)
    } else {
        tcp_sysctl_not_checked("T33", "TCP slow start after idle not checked under --root")
    });
    f.push(t25_frequency(host));
    f.extend(t28_socket_buffers(host, env_var));
    f.push(if host.is_live() {
        t29_udp_rcvbuf_errors(host)
    } else {
        t29_not_checked()
    });
    f.push(t30_irqbalance(host, spin));
    if let Some(family) = &a.family {
        f.extend(t26_family_layout(host, family, spin));
    }
    for nic in &a.nics {
        f.extend(t2_nic_irqs(host, nic, spin));
        f.extend(t6_nic_node(host, nic, spin));
        // A DPDK port has no kernel interface to ask.
        if let Nic::Interface(name) = nic {
            f.push(if host.is_live() {
                t31_ena_allowance(host, name, ethtool_stats)
            } else {
                t31_not_checked()
            });
            f.push(t32_mtu(host, name, env_var));
            #[cfg(feature = "nic")]
            {
                let mut cache = EthtoolCache::new();
                f.push(n1_adaptive_rx(host, name, &mut cache));
                f.push(n5_irq_headroom(host, name, &mut cache, spin));
                f.push(n6_fixed_rx_delay(host, name, &mut cache));
            }
        }
    }
    if !a.nics.is_empty() {
        f.extend(t20_irq_idle(host, &a.nics, spin));
    }
    let mut needs = Needs::new(Thread::Current, Role::Loop);
    if a.busy_poll {
        needs = needs.busy_polls();
    }
    if let Some(nic) = a.nics.first() {
        needs = needs.with_nic(nic.clone());
    }
    f.extend(k8s_checks(host, spin, &needs));
    f
}

fn line(f: &Finding) -> String {
    let tag = match (&f.status, f.severity) {
        (Status::Ok, _) => "ok",
        (Status::Unknown(_), _) => "UNKNOWN",
        (Status::Finding, Severity::Warn) => "WARN",
        (Status::Finding, _) => "info",
    };
    format!("{tag} {f}")
}

fn main() -> ExitCode {
    if std::env::args().skip(1).any(|a| a == "--help" || a == "-h") {
        println!(
            "{USAGE}\n\nRuns ergon-tune's host checks on this node and prints each finding with its fix.\nExit status: 0 reported, 1 refused (--require), 2 usage."
        );
        return ExitCode::SUCCESS;
    }
    let a = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ergon-tune: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let host = a.root.as_deref().map_or_else(Host::system, Host::at);
    let (cpus, from) = match (&a.hot, isolated_cpus(&host)) {
        (Some(c), _) => (c.clone(), "--hot".to_owned()),
        (None, Ok(c)) => (c, "isolated".to_owned()),
        (None, Err(e)) => (CpuSet::new(), format!("isolated: cannot read {e}")),
    };
    let not_hot = a.sockets.difference(&cpus);
    if !not_hot.is_empty() {
        eprintln!(
            "ergon-tune: --sockets {}: {not_hot} not among the hot CPUs ({from}); name them with --hot\n{USAGE}",
            a.sockets
        );
        return ExitCode::from(2);
    }
    let mut spin = HotSet::new();
    for c in cpus.iter() {
        spin.push(c, Role::Loop);
    }
    for c in a.sockets.iter() {
        spin = spin.makes_syscalls(c);
    }
    if cpus.is_empty() {
        println!(
            "hot CPUs: none ({from}): the per-CPU checks have nothing to check; name them with --hot"
        );
    } else {
        println!("hot CPUs: {cpus} ({from})");
    }
    let all = findings(&host, &a, &spin);
    let (mut warn, mut info, mut unknown, mut ok) = (0, 0, 0, 0);
    for f in &all {
        match (&f.status, f.severity) {
            (Status::Ok, _) => ok += 1,
            (Status::Unknown(_), _) => unknown += 1,
            (Status::Finding, Severity::Warn) => warn += 1,
            (Status::Finding, _) => info += 1,
        }
        if a.all || f.status != Status::Ok {
            println!("{}", line(f));
        }
    }
    println!("summary: {warn} warnings, {info} info, {unknown} unknown, {ok} ok");
    if a.require && cpus.is_empty() {
        // The per-CPU checks passed only because they had no CPU to look at.
        eprintln!("refused: no hot CPUs to check ({from}); name them with --hot");
        return ExitCode::from(1);
    }
    if a.require
        && let Some(refusal) = HostCheckPolicy::Require.refusal(&all)
    {
        eprintln!("refused: {refusal}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t33_live_cli_uses_tcp_flag() -> Result<(), Box<dyn std::error::Error>> {
        let host = Host::system();
        let spin = HotSet::new();
        for (flag, expected) in [(None, Severity::Info), (Some("--tcp"), Severity::Warn)] {
            let args = parse(flag.into_iter().map(str::to_owned))?;
            let all = findings(&host, &args, &spin);
            let t33 = all
                .iter()
                .find(|finding| finding.id == "T33")
                .ok_or("missing T33")?;
            assert_eq!(t33.severity, expected, "flag {flag:?}: {t33}");
        }
        Ok(())
    }
}
