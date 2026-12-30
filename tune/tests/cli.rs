//! The `ergon-tune` command against fixture hosts (`--root`): what it prints,
//! and its exit status with and without `--require`.
#![allow(missing_docs)]

mod common;

use std::process::{Command, Output};

use common::{c9g_tuned, debian_default};

type R = Result<(), Box<dyn std::error::Error>>;

fn run(root: &std::path::Path, args: &[&str]) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_ergon-tune"))
        .arg("--root")
        .arg(root)
        .args(args)
        .env_remove("ERGON_HOST_CHECKS")
        .output()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// The report lines of check `id`.
fn lines_of<'a>(out: &'a str, id: &str) -> Vec<&'a str> {
    out.lines()
        .filter(|l| l.split_whitespace().nth(1) == Some(id))
        .collect()
}

/// An untuned host: each warning is printed with its fix, then a summary,
/// and the command succeeds (it reports; `--require` refuses).
#[test]
fn an_untuned_host_prints_each_warning_and_a_summary() -> R {
    let f = debian_default("cli-untuned")?;
    let o = run(f.root(), &["--hot", "3"])?;
    let out = text(&o);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(out.contains("hot CPUs: 3 (--hot)"), "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("WARN T1 ")),
        "no T1 warning: {out}"
    );
    assert!(out.lines().any(|l| l.starts_with("WARN T3 ")), "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("summary: ") && l.contains(" warnings")),
        "{out}"
    );
    // A warning line is the finding itself, not the start-up switch's hint.
    assert!(!out.contains("ERGON_HOST_CHECKS=off"), "{out}");
    Ok(())
}

/// `--require` exits 1 naming the checks that refused, as a pod's start
/// would under `ERGON_HOST_CHECKS=require`.
#[test]
fn require_refuses_an_untuned_host() -> R {
    let f = debian_default("cli-require")?;
    let o = run(f.root(), &["--hot", "3", "--require"])?;
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("refused:") && out.contains("T1"), "{out}");
    Ok(())
}

/// Without `--hot` the hot CPUs are the node's isolated ones.
#[test]
fn the_hot_cpus_default_to_the_isolated_ones() -> R {
    let f = c9g_tuned("cli-isolated")?;
    let o = run(f.root(), &[])?;
    let out = text(&o);
    assert!(out.contains("hot CPUs: 1-7 (isolated)"), "{out}");
    assert!(!out.lines().any(|l| l.starts_with("WARN T1 ")), "{out}");
    Ok(())
}

#[test]
fn stall_checks_use_the_mounted_tree_and_distinguish_hot_from_isolated() -> R {
    let f = c9g_tuned("cli-stalls")?;
    f.file("/sys/devices/system/cpu/isolated", "3-4\n")?
        .file("/sys/devices/virtual/workqueue/cpumask", "11\n")?
        .file(
            "/sys/kernel/debug/sched/fair_server/cpu4/runtime",
            "50000000",
        )?
        .file("/proc/sys/vm/stat_interval", "1")?
        .file(
            "/sys/devices/system/machinecheck/machinecheck0/check_interval",
            "300\n",
        )?
        .file("/proc/stat", "cpu3 1 2 3 4 5 6 7 8\n")?
        .file("/sys/kernel/tracing/tracing_on", "0")?
        .file(
            "/sys/kernel/tracing/trace",
            include_str!("fixtures/osnoise.trace"),
        )?;
    let out = text(&run(f.root(), &["--hot", "3", "--all"])?);
    for (tag, detail) in [
        ("WARN T13 ", "CPU 4"),
        ("info T18 ", "host-side"),
        ("UNKNOWN T34 ", "cpu3/runtime"),
        ("info T34 ", "cpu4/runtime"),
        ("info T35 ", "vm.stat_interval=120"),
        ("ok T36 ", "CPU 3"),
        ("info T41 ", "every 300 s"),
    ] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(tag) && l.contains(detail)),
            "{tag}{detail}: {out}"
        );
    }
    f.remove("/sys/devices/system/cpu/isolated")?;
    let out = text(&run(f.root(), &["--all"])?);
    for id in ["T13", "T18", "T34", "T36"] {
        assert!(out.contains(&format!("UNKNOWN {id} ")), "{out}");
    }
    Ok(())
}

/// With no `--hot` and nothing isolated (or the isolated list unreadable),
/// no per-CPU check has anything to check: `--require` refuses rather than
/// passing a node it never looked at.
#[test]
fn require_refuses_when_there_are_no_hot_cpus() -> R {
    let f = c9g_tuned("cli-no-hot")?;
    f.file("/sys/devices/system/cpu/isolated", "\n")?;
    let o = run(f.root(), &["--require"])?;
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("hot CPUs: none (isolated)"), "{out}");
    assert!(out.contains("refused:") && out.contains("--hot"), "{out}");
    // Without --require it still reports and exits 0.
    let o = run(f.root(), &[])?;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    // An unreadable isolated list is said, not read as "none isolated".
    f.remove("/sys/devices/system/cpu/isolated")?;
    let o = run(f.root(), &["--require"])?;
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("cannot read"), "{out}");
    Ok(())
}

/// Under `--root`, T9 would read ergon-tune's own cgroup (`/proc/self`),
/// not an app's: it is reported as not checked, never as ok.
#[test]
fn t9_is_not_checked_under_root() -> R {
    let f = c9g_tuned("cli-t9-root")?;
    f.cgroup_v2("/")?;
    let o = run(f.root(), &["--all"])?;
    let out = text(&o);
    let t9 = lines_of(&out, "T9");
    assert_eq!(t9.len(), 1, "{out}");
    assert!(
        t9[0].starts_with("info T9 ") && t9[0].contains("not checked"),
        "{out}"
    );
    Ok(())
}

/// `/proc/sys/net` under a mounted root answers for ergon-tune's own network
/// namespace, not the node's: T21 is unknown there, never a warning or ok.
#[test]
fn t21_is_not_read_under_root() -> R {
    let f = c9g_tuned("cli-t21-root")?;
    f.file("/proc/sys/net/ipv4/tcp_autocorking", "1\n")?;
    let o = run(f.root(), &["--tcp", "--all"])?;
    let out = text(&o);
    let t21 = lines_of(&out, "T21");
    assert_eq!(t21.len(), 1, "{out}");
    assert!(
        t21[0].starts_with("UNKNOWN T21 ") && t21[0].contains("--root"),
        "{out}"
    );
    Ok(())
}

/// The idle restart setting belongs to the sender's network namespace.
#[test]
fn t33_is_not_read_under_root() -> R {
    let f = c9g_tuned("cli-t33-root")?;
    f.file("/proc/sys/net/ipv4/tcp_slow_start_after_idle", "1\n")?;
    let o = run(f.root(), &["--all"])?;
    let out = text(&o);
    let t33 = lines_of(&out, "T33");
    assert_eq!(t33.len(), 1, "{out}");
    assert!(
        t33[0].starts_with("UNKNOWN T33 ") && t33[0].contains("--root"),
        "{out}"
    );
    Ok(())
}

/// The T37 probe spins on this machine's CPUs, so it runs only when asked,
/// and never for a tree.
#[test]
fn shared_stops_are_probed_only_when_asked_and_not_under_root() -> R {
    let f = debian_default("cli-t37")?;
    let out = text(&run(f.root(), &["--hot", "2-3", "--all"])?);
    assert_eq!(lines_of(&out, "T37"), Vec::<&str>::new());
    let out = text(&run(f.root(), &["--hot", "2-3", "--shared-stops"])?);
    let t37 = lines_of(&out, "T37");
    assert_eq!(t37.len(), 1, "{t37:?}");
    assert!(
        t37[0].starts_with("UNKNOWN T37 ") && t37[0].contains("--root"),
        "{}",
        t37[0]
    );
    Ok(())
}

/// The T38 probe spins on this machine's CPUs, so it runs only when asked,
/// for a whole number of seconds, and never for a tree.
#[test]
fn steal_is_probed_only_when_asked_and_not_under_root() -> R {
    let f = debian_default("cli-t38")?;
    let out = text(&run(f.root(), &["--hot", "2-3", "--all"])?);
    assert_eq!(lines_of(&out, "T38"), Vec::<&str>::new());
    let out = text(&run(f.root(), &["--hot", "2-3", "--steal-probe", "60"])?);
    let t38 = lines_of(&out, "T38");
    assert_eq!(t38.len(), 1, "{t38:?}");
    assert!(
        t38[0].starts_with("UNKNOWN T38 ") && t38[0].contains("--root"),
        "{}",
        t38[0]
    );
    for bad in ["0", "soon"] {
        let o = run(f.root(), &["--steal-probe", bad])?;
        assert_eq!(o.status.code(), Some(2), "{bad}: {}", text(&o));
    }
    Ok(())
}

/// A named NIC adds its interrupt checks (T2, T6, T20).
#[test]
fn a_nic_adds_its_interrupt_checks() -> R {
    let f = debian_default("cli-nic")?;
    let o = run(f.root(), &["--hot", "3", "--nic", "ens5", "--all"])?;
    let out = text(&o);
    for id in ["T2", "T6", "T20"] {
        assert!(
            out.lines().any(|l| l.split_whitespace().nth(1) == Some(id)),
            "{id} not run: {out}"
        );
    }
    // ens5's queue 3 interrupts on hot CPU 3.
    assert!(out.lines().any(|l| l.starts_with("WARN T2 ")), "{out}");
    Ok(())
}

/// A named interface adds the moderation checks: the kernel answers them for
/// the running host only, so a tree gives unknown, never ok. A DPDK port has
/// no interface to ask.
#[cfg(feature = "nic")]
#[test]
fn an_interface_adds_the_moderation_checks() -> R {
    let f = c9g_tuned("cli-moderation")?;
    let out = text(&run(f.root(), &["--nic", "ens6", "--all"])?);
    for id in ["N1", "N5", "N6"] {
        let lines = lines_of(&out, id);
        assert_eq!(lines.len(), 1, "{id}: {out}");
        assert!(lines[0].starts_with("UNKNOWN "), "{}", lines[0]);
    }
    let out = text(&run(f.root(), &["--nic", "0000:00:06.0", "--all"])?);
    assert_eq!(lines_of(&out, "N1"), Vec::<&str>::new());
    Ok(())
}

/// A loop on kernel sockets is told about the tick, not warned.
#[test]
fn socket_loops_are_not_warned_about_nohz_full() -> R {
    let f = c9g_tuned("cli-sockets")?;
    f.file("/sys/devices/system/cpu/nohz_full", "\n")?;
    // Only the CPUs named: a loop on shared memory beside them is still warned.
    let out = text(&run(f.root(), &["--hot", "2-3", "--sockets", "3"])?);
    let t1 = lines_of(&out, "T1");
    assert_eq!(t1.len(), 2, "{out}");
    assert!(
        t1.iter()
            .any(|l| l.starts_with("WARN ") && l.contains("CPU 2 (loop)")),
        "{out}"
    );
    assert!(
        t1.iter()
            .any(|l| l.starts_with("info ") && l.contains("CPU 3 (loop)")),
        "{out}"
    );
    // The application's TCP or busy polling says nothing about a CPU.
    for flag in ["--tcp", "--busy-poll"] {
        let out = text(&run(f.root(), &["--hot", "3", flag])?);
        let t1 = lines_of(&out, "T1");
        assert!(t1.len() == 1 && t1[0].starts_with("WARN "), "{flag}: {out}");
    }
    // A CPU that is not hot is a mistake, not a silent no-op.
    let o = run(f.root(), &["--hot", "3", "--sockets", "3-4"])?;
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("--sockets 3-4"), "{}", text(&o));
    Ok(())
}

/// Busy polling is checked for a kernel socket path only: `--sockets` or a
/// kernel `--nic`, and not when the sockets busy-poll themselves. Swap is a
/// node setting and is always checked.
#[test]
fn busy_polling_is_checked_for_kernel_sockets_and_swap_always() -> R {
    let f = debian_default("cli-busy-poll")?;
    f.file("/proc/swaps", "Filename Type Size Used Priority\n")?;
    let out = text(&run(f.root(), &["--hot", "3"])?);
    assert_eq!(lines_of(&out, "T39"), Vec::<&str>::new(), "{out}");
    for args in [
        &["--hot", "3", "--sockets", "3"][..],
        &["--hot", "3", "--nic", "ens5"],
    ] {
        let out = text(&run(f.root(), args)?);
        let t39 = lines_of(&out, "T39");
        assert!(
            t39.len() == 1 && t39[0].starts_with("info "),
            "{args:?}: {out}"
        );
    }
    for args in [
        &["--hot", "3", "--sockets", "3", "--busy-poll"][..],
        &["--hot", "3", "--nic", "0000:00:05.0"],
    ] {
        let out = text(&run(f.root(), args)?);
        assert_eq!(lines_of(&out, "T39"), Vec::<&str>::new(), "{args:?}: {out}");
    }
    let out = text(&run(f.root(), &["--hot", "3", "--all"])?);
    assert_eq!(lines_of(&out, "T40").len(), 1, "{out}");
    Ok(())
}

/// The network checks run, a named interface adds its own, and under
/// `--root` what only the running namespace can answer is said, never ok.
#[test]
fn the_network_checks_run_and_root_says_what_it_cannot_see() -> R {
    let f = c9g_tuned("cli-net")?;
    f.file("/sys/class/net/ens6/mtu", "1500\n")?;
    f.file("/proc/net/snmp", "Udp: RcvbufErrors\nUdp: 0\n")?;
    let o = run(f.root(), &["--nic", "ens6", "--all"])?;
    let out = text(&o);
    for id in ["T28", "T29", "T30", "T31", "T32"] {
        assert!(
            out.lines().any(|l| l.split_whitespace().nth(1) == Some(id)),
            "{id} not run: {out}"
        );
    }
    for id in ["T29", "T31"] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("UNKNOWN {id} ")) && l.contains("--root")),
            "{id}: {out}"
        );
    }
    Ok(())
}

/// A tree may be a mounted node's or a captured one's: the reason given for
/// not reading T29 and T31 holds for both, and T31 is unknown there for a
/// NIC that is not ENA too, never ok.
#[test]
fn root_gives_a_reason_that_holds_for_a_captured_tree() -> R {
    let f = common::azure("cli-net-captured")?;
    let o = run(f.root(), &["--nic", "enP30832s1", "--all"])?;
    let out = text(&o);
    for id in ["T29", "T31"] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("UNKNOWN {id} ")) && l.contains("captured")),
            "{id}: {out}"
        );
    }
    Ok(())
}

/// A bad argument is a usage error (exit 2), never a silent default.
#[test]
fn a_bad_argument_is_a_usage_error() -> R {
    let f = debian_default("cli-usage")?;
    for args in [&["--hot", "x"][..], &["--frobnicate"], &["--nic"]] {
        let o = run(f.root(), args)?;
        let out = text(&o);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {out}");
        assert!(out.contains("usage: ergon-tune"), "{args:?}: {out}");
    }
    Ok(())
}
