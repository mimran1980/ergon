//! Isolated CPU and host-side stall checks against synthetic kernel files.
#![allow(missing_docs)]

mod common;

use common::Fixture;
use ergon_tune::{
    HostCheckPolicy, HotSet, Role, Severity, Status, t13_workqueue_cpumask, t18_steal,
    t34_fair_server, t35_stat_interval, t36_host_stalls, t41_mce_poll,
};

type R = Result<(), Box<dyn std::error::Error>>;

const ISOLATED: &str = "/sys/devices/system/cpu/isolated";
const MASK: &str = "/sys/devices/virtual/workqueue/cpumask";
const INTERVAL: &str = "/proc/sys/vm/stat_interval";
const MCE_INTERVAL: &str = "/sys/devices/system/machinecheck/machinecheck0/check_interval";
const MCE_IGNORE_CE: &str = "/sys/devices/system/machinecheck/machinecheck0/ignore_ce";
/// What `check_interval` 0 does not stop.
const MCE_STORM: &str = "a storm of corrected errors (CMCI storm) can still start the timer";
const TRACE: &str = "/sys/kernel/tracing/trace";
const TRACING: &str = "/sys/kernel/tracing/tracing_on";
const SAMPLE: &str = include_str!("fixtures/osnoise.trace");

#[test]
fn fair_server_keeps_each_cpus_result_even_when_one_is_hidden() -> R {
    let f = Fixture::empty("fair-server")?;
    f.file(ISOLATED, "2-3\n")?
        .file("/sys/fs/cgroup/cpuset.cpus.isolated", "4\n")?;
    let base = "/sys/kernel/debug/sched/fair_server";
    f.file(&format!("{base}/cpu2/runtime"), "0\n")?
        .file(&format!("{base}/cpu3/runtime"), "50000000\n")?;
    let all = t34_fair_server(&f.host());
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].status, Status::Ok);
    assert!(all[1].is_finding());
    for part in ["50000000 ns", "Fix", "cpu3/runtime", "SCHED_FIFO"] {
        assert!(all[1].message.contains(part), "{}", all[1]);
    }
    assert!(all[2].is_unknown());
    assert!(all[2].to_string().contains("cpu4/runtime"));
    for value in ["", "-1", "0\n500", "off"] {
        f.file(&format!("{base}/cpu2/runtime"), value)?;
        assert!(t34_fair_server(&f.host())[0].is_unknown());
    }
    Ok(())
}

#[test]
fn interval_uses_the_node_target_in_seconds() -> R {
    let f = Fixture::empty("stat-interval")?;
    for value in ["0", "1", "119"] {
        f.file(INTERVAL, value)?;
        let v = t35_stat_interval(&f.host());
        assert!(v.is_finding());
        assert!(v.message.contains("sysctl -w vm.stat_interval=120"));
        assert!(v.message.contains(&format!("{value} s")));
    }
    for value in ["120\n", "180"] {
        f.file(INTERVAL, value)?;
        assert_eq!(t35_stat_interval(&f.host()).status, Status::Ok);
    }
    for value in ["", "-1", "120s", "120\n1", "4294967296"] {
        f.file(INTERVAL, value)?;
        assert!(t35_stat_interval(&f.host()).is_unknown());
    }
    Ok(())
}

#[test]
fn mce_polling_is_reported_with_its_period_fix_and_cost() -> R {
    let f = Fixture::empty("mce-poll")?;
    f.file(MCE_INTERVAL, "300\n")?.file(MCE_IGNORE_CE, "0\n")?;
    let v = t41_mce_poll(&f.host());
    assert_eq!(v.id, "T41");
    assert!(v.is_finding(), "{v}");
    assert_eq!(v.severity, Severity::Info);
    assert!(v.evidence.contains("not measured here"), "{v}");
    for part in [
        "every 300 s",
        "isolated CPUs",
        "NIC interrupts",
        &format!("`echo 0 > {MCE_INTERVAL}`"),
        "turns periodic polling off on every CPU",
        "each boot",
        "mce=ignore_ce",
        // The trade: what is still reported, and what is lost.
        "where CMCI is already enabled (the hardware has it and the boot line has no mce=no_cmci)",
        "its interrupts still report corrected errors",
        MCE_STORM,
        "no longer logged",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    // A kernel without ignore_ce still polls.
    f.remove(MCE_IGNORE_CE)?.file(MCE_INTERVAL, "1\n")?;
    let v = t41_mce_poll(&f.host());
    assert!(v.is_finding(), "{v}");
    assert!(v.message.contains("every 1 s"), "{v}");
    // The setting is shared, so any online CPU's file answers for all.
    let f = Fixture::empty("mce-poll-cpu0-offline")?;
    let cpu2 = MCE_INTERVAL.replace("machinecheck0", "machinecheck2");
    f.file(&cpu2, "300\n")?;
    let v = t41_mce_poll(&f.host());
    assert!(v.is_finding(), "{v}");
    assert!(v.message.contains(&cpu2), "{v}");
    Ok(())
}

#[test]
fn mce_polling_off_or_absent_is_ok() -> R {
    let f = Fixture::empty("mce-poll-off")?;
    // arm64, or mce=off: no machine-check directory.
    f.dir("/sys/devices/system/cpu")?;
    assert_eq!(t41_mce_poll(&f.host()).status, Status::Ok);
    f.file(MCE_INTERVAL, "0\n")?;
    let without_ignore_ce = t41_mce_poll(&f.host());
    f.file(MCE_IGNORE_CE, "0\n")?;
    for v in [without_ignore_ce, t41_mce_poll(&f.host())] {
        assert_eq!(v.status, Status::Ok, "{v}");
        for part in [
            "periodic machine-check polling is off (check_interval 0)",
            "where CMCI is enabled",
            MCE_STORM,
        ] {
            assert!(v.message.contains(part), "{part:?} not in {v}");
        }
    }
    f.file(MCE_INTERVAL, "300\n")?.file(MCE_IGNORE_CE, "1\n")?;
    let v = t41_mce_poll(&f.host());
    assert_eq!(v.status, Status::Ok, "{v}");
    assert!(v.message.contains("ignore_ce"), "{v}");
    // ignore_ce turns CMCI off too, so no storm starts the timer.
    assert!(!v.message.contains("storm"), "{v}");
    Ok(())
}

#[test]
fn mce_polling_is_unknown_when_a_file_does_not_answer() -> R {
    let f = Fixture::empty("mce-poll-unknown")?;
    // No /sys at all is not a machine without machine checks.
    assert!(t41_mce_poll(&f.host()).is_unknown());
    f.dir("/sys/devices/system/machinecheck")?;
    assert!(t41_mce_poll(&f.host()).is_unknown());
    f.file(MCE_IGNORE_CE, "0\n")?;
    assert!(t41_mce_poll(&f.host()).is_unknown());
    for value in ["", "-1", "300s", "300\n0"] {
        f.file(MCE_INTERVAL, value)?;
        let v = t41_mce_poll(&f.host());
        assert!(v.is_unknown(), "{value:?}: {v}");
        assert!(v.to_string().contains(MCE_INTERVAL), "{v}");
    }
    f.file(MCE_INTERVAL, "300\n")?;
    for value in ["", "-1", "off"] {
        f.file(MCE_IGNORE_CE, value)?;
        let v = t41_mce_poll(&f.host());
        assert!(v.is_unknown(), "{value:?}: {v}");
        assert!(v.to_string().contains(MCE_IGNORE_CE), "{v}");
    }
    // Present, but it cannot be read: not the same as missing.
    f.remove(MCE_IGNORE_CE)?.dir(MCE_IGNORE_CE)?;
    let v = t41_mce_poll(&f.host());
    assert!(v.is_unknown(), "{v}");
    assert_eq!(HostCheckPolicy::Require.refusal(&[v]), None);
    Ok(())
}

#[test]
fn workqueue_mask_includes_isolated_cpus_outside_the_hot_subset() -> R {
    let f = Fixture::empty("workqueue-isolated")?;
    let hot = HotSet::new().with(3, Role::Loop);
    f.file(ISOLATED, "3,33\n")?
        .file("/sys/devices/system/cpu/online", "0-35\n")?
        .file(MASK, "00000002,00000001\n")?;
    let v = t13_workqueue_cpumask(&f.host(), &hot);
    assert!(v.is_warning(), "{v}");
    assert!(v.message.contains("CPU 33"));
    assert!(v.message.contains("echo 1 >"));
    assert!(HostCheckPolicy::Require.refusal(&[v]).is_some());
    f.file(MASK, "00000000,00000001\n")?;
    assert_eq!(t13_workqueue_cpumask(&f.host(), &hot).status, Status::Ok);
    f.file("/sys/fs/cgroup/cpuset.cpus.isolated", "malformed")?;
    assert!(t13_workqueue_cpumask(&f.host(), &hot).is_unknown());
    assert!(t34_fair_server(&f.host())[0].is_unknown());
    f.remove("/sys/fs/cgroup/cpuset.cpus.isolated")?;
    f.remove(ISOLATED)?;
    assert!(t13_workqueue_cpumask(&f.host(), &hot).is_unknown());
    Ok(())
}

#[test]
fn guest_irqs_are_distinct_from_hw_gaps_and_steal_ticks() -> R {
    let f = Fixture::empty("host-stalls")?;
    f.file(TRACING, "0\n")?.file(TRACE, SAMPLE)?.file(
        "/proc/stat",
        "cpu3 1 2 3 4 5 6 7 8 0 0\ncpu4 1 2 3 4 5 6 7 0 0 0\n",
    )?;
    let hot = HotSet::new().with(3, Role::Loop).with(4, Role::Sender);
    let stalls = t36_host_stalls(&f.host(), &hot);
    assert_eq!(stalls.len(), 2);
    assert_eq!(stalls[0].status, Status::Ok);
    assert!(stalls[1].message.contains("CPU 4 (sender)"));
    assert!(stalls[1].message.contains("HW=3"));
    let steal = t18_steal(&f.host(), &hot);
    assert!(steal.message.contains("CPU 3 (loop)"));
    for v in [&steal, &stalls[1]] {
        assert!(v.is_finding(), "{v}");
        assert_eq!(v.severity, Severity::Info);
        assert_ne!(v.evidence, "");
        for part in ["host-side", "Fix", "guest"] {
            assert!(v.message.contains(part), "{v}");
        }
    }
    assert_eq!(
        t18_steal(&f.host(), &HotSet::new().with(4, Role::Sender)).status,
        Status::Ok
    );
    Ok(())
}

#[test]
fn only_stopped_osnoise_with_complete_cpu_rows_can_pass() -> R {
    let f = Fixture::empty("host-stalls-unknown")?;
    let hot = HotSet::new().with(3, Role::Loop);
    f.file(TRACING, "1\n")?.file(TRACE, SAMPLE)?;
    assert!(t36_host_stalls(&f.host(), &hot)[0].is_unknown());
    f.file(TRACING, "0\n")?;
    f.remove(TRACE)?;
    assert!(t36_host_stalls(&f.host(), &hot)[0].is_unknown());
    for trace in [
        String::new(),
        SAMPLE.replace("tracer: osnoise", "tracer: nop"),
        SAMPLE.replace("# TASK", "# osnoise is tainted!\n# TASK"),
        SAMPLE.replace("[003]", "[013]"),
        SAMPLE.replace("27 0 0 2 1 0", "27 x 0 2 1 0"),
        SAMPLE.replace("27 0 0 2 1 0", "27 0"),
    ] {
        f.file(TRACE, &trace)?;
        assert!(t36_host_stalls(&f.host(), &hot)[0].is_unknown());
    }
    Ok(())
}

#[test]
fn read_only_files_supply_all_five_results() -> R {
    let f = Fixture::empty("read-only-stalls")?;
    let node = f.host();
    let hot = HotSet::new().with(3, Role::Loop);
    let files = [
        (ISOLATED, "3\n"),
        (MASK, "1\n"),
        ("/sys/kernel/debug/sched/fair_server/cpu3/runtime", "0\n"),
        (INTERVAL, "120\n"),
        ("/proc/stat", "cpu3 4 5 6 7 8 9 10 0 0 0\n"),
        (TRACING, "0\n"),
        (TRACE, SAMPLE),
    ];
    for (path, contents) in files {
        f.file(path, contents)?;
        let file = node.path(path);
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(file, permissions)?;
    }
    assert_eq!(t13_workqueue_cpumask(&node, &hot).status, Status::Ok);
    assert_eq!(t18_steal(&node, &hot).status, Status::Ok);
    assert_eq!(t34_fair_server(&node)[0].status, Status::Ok);
    assert_eq!(t35_stat_interval(&node).status, Status::Ok);
    assert_eq!(t36_host_stalls(&node, &hot)[0].status, Status::Ok);
    for (path, contents) in files {
        assert_eq!(std::fs::read_to_string(node.path(path))?, contents);
    }
    Ok(())
}

#[test]
fn hidden_sources_are_unknown_and_do_not_block_require() -> R {
    let f = Fixture::empty("hidden-stalls")?;
    f.file(ISOLATED, "3\n")?.dir("/proc/sys/vm")?;
    let node = f.host();
    let hot = HotSet::new().with(3, Role::Loop);
    let mut all = t34_fair_server(&node);
    all.push(t35_stat_interval(&node));
    all.push(t13_workqueue_cpumask(&node, &hot));
    all.push(t18_steal(&node, &hot));
    all.extend(t36_host_stalls(&node, &hot));
    assert_eq!(all.len(), 5);
    for v in &all {
        assert!(v.is_unknown(), "{v}");
        assert_ne!(v.evidence, "");
    }
    assert_eq!(HostCheckPolicy::Require.refusal(&all), None);
    Ok(())
}
