//! Node settings that can interrupt an isolated CPU and evidence of gaps
//! below the guest kernel. Nothing here starts a tracer or spins on a CPU.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read as _};

use crate::cpu::isolated_cpus;
use crate::finding::{Finding, HotSet, Severity};
use crate::host::{Host, ReadError};

const T34_EVIDENCE: &str = "Linux kernel/sched/debug.c (fair_server runtime in ns) and \
     k8s/nri-shared-cpus/BENCHMARKS.md (What reached the exclusive CPU, and the fix)";
const T35_EVIDENCE: &str = "Linux Documentation/admin-guide/sysctl/vm.rst (stat_interval), \
     mm/vmstat.c and k8s/nri-shared-cpus/lab/lib.sh (120 s target, effect not measured here)";
const T36_EVIDENCE: &str = "Linux Documentation/trace/osnoise-tracer.rst (HW interference), \
     kernel/trace/trace_osnoise.c (run_osnoise) and k8s/nri-shared-cpus/BENCHMARKS.md \
     (The floor: below the guest kernel)";
const T41_EVIDENCE: &str = "Linux arch/x86/kernel/cpu/mce/core.c (mce_timer_fn, TIMER_PINNED; \
     mce_start_timer), mce/threshold.c (cmci_storm_begin) and Documentation/ABI/testing/sysfs-mce \
     (check_interval, ignore_ce); not measured here";

fn number(host: &Host, path: &str) -> Result<u64, ReadError> {
    host.read(path)?
        .trim()
        .parse()
        .map_err(|_| ReadError::Malformed {
            path: path.to_owned(),
            detail: "expected one unsigned integer",
        })
}

/// T34: the fair deadline server's runtime on each isolated CPU.
///
/// Advisory because disabling it where real-time tasks run can starve
/// ordinary tasks. An unreadable CPU gets its own unknown result.
#[must_use]
pub fn t34_fair_server(host: &Host) -> Vec<Finding> {
    let (id, sev) = ("T34", Severity::Info);
    let isolated = match isolated_cpus(host) {
        Ok(set) => set,
        Err(e) => {
            return vec![Finding::unknown(
                id,
                sev,
                T34_EVIDENCE,
                "cannot identify isolated CPUs for the fair server check".to_owned(),
                e,
            )];
        }
    };
    if isolated.is_empty() {
        return vec![Finding::unknown(
            id,
            sev,
            T34_EVIDENCE,
            "cannot check fair server runtime".to_owned(),
            "no isolated CPUs visible",
        )];
    }
    let mut out = Vec::new();
    for cpu in isolated.iter() {
        let path = format!("/sys/kernel/debug/sched/fair_server/cpu{cpu}/runtime");
        let what = format!("CPU {cpu} fair server runtime");
        out.push(match number(host, &path) {
            Err(e) => Finding::unknown(id, sev, T34_EVIDENCE, what, e),
            Ok(0) => Finding::ok(id, sev, T34_EVIDENCE, format!("{what} is 0 ns")),
            Ok(ns) => Finding::found(
                id,
                sev,
                T34_EVIDENCE,
                format!(
                    "{what} is {ns} ns. The deadline server's timer can send reschedule IPIs \
                     and keep the tick running. Fix (node): only if no real-time tasks run \
                     there, `echo 0 > {path}` after debugfs mounts at each boot. With \
                     SCHED_FIFO or other real-time work, keep it enabled to prevent starvation"
                ),
            ),
        });
    }
    out
}

/// T35: allow at least 120 seconds between VM statistics updates.
/// This is the node tuning target, with less current statistics as the cost.
#[must_use]
pub fn t35_stat_interval(host: &Host) -> Finding {
    const PATH: &str = "/proc/sys/vm/stat_interval";
    const TARGET: i32 = 120;
    let (id, sev) = ("T35", Severity::Info);
    // The kernel holds it in an `int`.
    let interval = number(host, PATH).and_then(|n| {
        i32::try_from(n).map_err(|_| ReadError::Malformed {
            path: PATH.to_owned(),
            detail: "interval out of range",
        })
    });
    match interval {
        Err(e) => Finding::unknown(
            id,
            sev,
            T35_EVIDENCE,
            "cannot read vm.stat_interval".to_owned(),
            e,
        ),
        Ok(n) if n >= TARGET => {
            Finding::ok(id, sev, T35_EVIDENCE, format!("vm.stat_interval is {n} s"))
        }
        Ok(n) => Finding::found(
            id,
            sev,
            T35_EVIDENCE,
            format!(
                "vm.stat_interval is {n} s. Updating VM statistics can wake a worker on a CPU \
                 whose counters changed (Linux 6.5 and later do not start one on an isolated \
                 CPU). Fix (node): `sysctl -w vm.stat_interval={TARGET}` if less frequent \
                 updates are acceptable"
            ),
        ),
    }
}

/// T41: no CPU polls its machine-check banks from a periodic timer (x86).
///
/// The kernel pins one such timer to each CPU, so isolation does not move
/// it. Information: turning it off gives up the corrected errors that only
/// polling finds. Ok with periodic polling off, or with no machine-check
/// directory (arm64, or `mce=off`). At `check_interval` 0 a storm of
/// corrected errors (CMCI storm) can still start the timer.
#[must_use]
pub fn t41_mce_poll(host: &Host) -> Finding {
    const PARENT: &str = "/sys/devices/system";
    let (id, sev) = ("T41", Severity::Info);
    let ok = |message: String| Finding::ok(id, sev, T41_EVIDENCE, message);
    let unknown = |reason: ReadError| {
        Finding::unknown(
            id,
            sev,
            T41_EVIDENCE,
            "cannot tell whether a timer polls for machine-check errors".to_owned(),
            reason,
        )
    };
    let dir = format!("{PARENT}/machinecheck");
    let names = match host.list(&dir) {
        Ok(names) => names,
        Err(ReadError::Io {
            kind: ErrorKind::NotFound,
            ..
        }) if host.is_dir(PARENT) => {
            return ok("the kernel has no x86 machine-check polling".to_owned());
        }
        Err(e) => return unknown(e),
    };
    // One directory per online CPU, all showing the same two variables.
    let Some(cpu) = names.iter().find(|n| n.starts_with("machinecheck")) else {
        return unknown(ReadError::Malformed {
            path: dir,
            detail: "no CPU's directory in it",
        });
    };
    let path = format!("{dir}/{cpu}/check_interval");
    let secs = match number(host, &path) {
        Err(e) => return unknown(e),
        Ok(0) => {
            return ok(
                "periodic machine-check polling is off (check_interval 0); where CMCI is enabled, \
                 a storm of corrected errors (CMCI storm) can still start the timer"
                    .to_owned(),
            );
        }
        Ok(n) => n,
    };
    match number(host, &format!("{dir}/{cpu}/ignore_ce")) {
        Ok(0)
        | Err(ReadError::Io {
            kind: ErrorKind::NotFound,
            ..
        }) => {}
        Ok(_) => return ok("machine-check polling is off (ignore_ce is set)".to_owned()),
        Err(e) => return unknown(e),
    }
    Finding::found(
        id,
        sev,
        T41_EVIDENCE,
        format!(
            "a timer pinned to each CPU polls for machine-check errors every {secs} s (more often \
             while it finds errors). It runs on isolated CPUs (isolcpus and nohz_full do not move \
             it) and on CPUs taking NIC interrupts. Fix (node, root): `echo 0 > {path}` turns \
             periodic polling off on every CPU; repeat it after each boot. The cost: corrected \
             hardware errors that only polling finds are no longer logged; where CMCI is already \
             enabled (the hardware has it and the boot line has no mce=no_cmci), its interrupts \
             still report corrected errors, and a storm of corrected errors (CMCI storm) can \
             still start the timer. Booting with `mce=ignore_ce` stops the timer too, but also \
             turns CMCI off"
        ),
    )
}

const TRACING: &str = "/sys/kernel/tracing/tracing_on";
const TRACE: &str = "/sys/kernel/tracing/trace";

// The maximum gap includes *all* interference. Only HW counts samples
// with no intervening event, even in a window with unrelated IRQs.
fn osnoise_row(line: &str) -> Option<(u32, u64)> {
    let (_, rest) = line.rsplit_once('[')?;
    let (cpu, rest) = rest.split_once(']')?;
    let (_, data) = rest.split_once(':')?;
    let mut fields = data.split_whitespace();
    let runtime = fields.next()?.parse::<u64>().ok()?;
    let _noise = fields.next()?.parse::<u64>().ok()?;
    let available = fields.next()?.parse::<f64>().ok()?;
    let _max = fields.next()?.parse::<u64>().ok()?;
    let hw = fields.next()?.parse::<u64>().ok()?;
    for _ in 0..4 {
        // NMI, IRQ, softirq, thread.
        fields.next()?.parse::<u64>().ok()?;
    }
    if fields.next().is_some() || runtime == 0 || !(0.0..=100.0).contains(&available) {
        return None;
    }
    Some((cpu.parse().ok()?, hw))
}

fn hw_counts(host: &Host) -> Result<BTreeMap<u32, u64>, ReadError> {
    // Opening trace can pause an active session. Only inspect stopped
    // captures, never consume trace_pipe, and bound the size of a dump.
    const LIMIT: usize = 4 * 1024 * 1024;
    if number(host, TRACING)? != 0 {
        return Err(ReadError::Malformed {
            path: TRACING.to_owned(),
            detail: "need a stopped osnoise capture",
        });
    }
    let mut trace = String::new();
    host.open(TRACE)?
        .take(LIMIT as u64 + 1)
        .read_to_string(&mut trace)
        .map_err(|e| ReadError::io(TRACE, &e))?;
    let invalid = |detail| ReadError::Malformed {
        path: TRACE.to_owned(),
        detail,
    };
    if trace.len() > LIMIT {
        return Err(invalid("trace exceeds 4 MiB"));
    }
    if trace.lines().next() != Some("# tracer: osnoise") || trace.contains("# osnoise is tainted") {
        return Err(invalid("expected an untainted osnoise trace"));
    }
    let mut counts = BTreeMap::<u32, u64>::new();
    for line in trace.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (cpu, hw) = osnoise_row(line).ok_or_else(|| invalid("invalid osnoise summary"))?;
        let total = counts.entry(cpu).or_default();
        *total = total.saturating_add(hw);
    }
    Ok(counts)
}

/// T36: short stalls with no recorded guest interference on spinning CPUs.
///
/// Reads a stopped tracefs `osnoise` capture. HW samples suggest host or
/// hardware interference but cannot identify the cause or its duration.
#[must_use]
pub fn t36_host_stalls(host: &Host, cpus: &HotSet) -> Vec<Finding> {
    let (id, sev) = ("T36", Severity::Info);
    let spinning = cpus.spinning();
    let cannot = "cannot check for host-side stalls without guest interrupts";
    if spinning.is_empty() {
        return vec![Finding::unknown(
            id,
            sev,
            T36_EVIDENCE,
            cannot.to_owned(),
            "no busy-spinning CPU to check",
        )];
    }
    let counts = match hw_counts(host) {
        Ok(counts) => counts,
        Err(e) => {
            return vec![Finding::unknown(
                id,
                sev,
                T36_EVIDENCE,
                cannot.to_owned(),
                e,
            )];
        }
    };
    let mut out = Vec::new();
    for cpu in spinning.iter() {
        let name = cpus.describe(cpu);
        out.push(match counts.get(&cpu) {
            None => Finding::unknown(
                id,
                sev,
                T36_EVIDENCE,
                format!("{cannot} on {name}"),
                format!("no osnoise summary for that CPU in {TRACE}"),
            ),
            Some(0) => Finding::ok(
                id,
                sev,
                T36_EVIDENCE,
                format!("{name} osnoise HW=0 in the captured windows"),
            ),
            Some(hw) => Finding::found(
                id,
                sev,
                T36_EVIDENCE,
                format!(
                    "{name} osnoise HW={hw} in {TRACE}. Gaps without a recorded guest interrupt \
                     or task switch suggest host-side stalls (hypervisor or hardware), even \
                     with zero steal ticks. Fix: in a virtual machine no guest setting removes \
                     them, so ask for dedicated CPUs or move hosts. On bare metal check firmware \
                     interrupts (SMIs) and power management, with the kernel's `hwlat` tracer"
                ),
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::osnoise_row;

    #[test]
    fn hw_is_separate_from_max_and_all_four_guest_counts() {
        assert_eq!(
            osnoise_row("<...>-860 [001] .... 81.638154: 1000000 656 99.93440 74 23 0 1006 16 3"),
            Some((1, 23))
        );
        assert_eq!(osnoise_row("task-1 [003] .... 1.0: 20 1 95.0 1 0 0"), None);
    }
}
