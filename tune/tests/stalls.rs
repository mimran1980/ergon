//! Isolated CPU and host-side stall checks against synthetic kernel files.
#![allow(missing_docs)]

mod common;

use common::Fixture;
use ergon_tune::{
    HostCheckPolicy, HotSet, Role, Severity, Status, t13_workqueue_cpumask, t18_steal,
    t34_fair_server, t35_stat_interval, t36_host_stalls,
};

type R = Result<(), Box<dyn std::error::Error>>;

const ISOLATED: &str = "/sys/devices/system/cpu/isolated";
const MASK: &str = "/sys/devices/virtual/workqueue/cpumask";
const INTERVAL: &str = "/proc/sys/vm/stat_interval";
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
