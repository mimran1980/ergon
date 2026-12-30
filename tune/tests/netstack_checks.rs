//! T28-T32 and K8, the network settings: each against fixture trees that
//! fire it, find it fine, and cannot read it.
#![allow(missing_docs)]

mod common;

use common::{Fixture, c9g_tuned, debian_default, pod};
use ergon_tune::{
    Finding, HostCheckPolicy, HotSet, Needs, Nic, Role, Severity, Status, Thread, k8s_checks,
    t28_socket_buffers, t29_udp_rcvbuf_errors, t30_irqbalance, t31_ena_allowance, t32_mtu,
    t39_busy_poll, unknown_stops_require,
};

type R = Result<(), Box<dyn std::error::Error>>;
type Made = Result<Fixture, Box<dyn std::error::Error>>;

fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        vars.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| (*v).to_owned())
    }
}

#[track_caller]
fn has(f: &Finding, parts: &[&str]) {
    for part in parts {
        assert!(f.message.contains(part), "{part:?} not in {f}");
    }
}

#[track_caller]
fn unknown_with(f: &Finding, part: &str) {
    assert!(f.is_unknown(), "{f}");
    assert!(f.to_string().contains(part), "{part:?} not in {f}");
}

// ---------------------------------------------------------------- T28

fn limits(name: &str, rmem: &str, wmem: &str) -> Made {
    let f = Fixture::empty(name)?;
    f.file("/proc/sys/net/core/rmem_max", &format!("{rmem}\n"))?;
    f.file("/proc/sys/net/core/wmem_max", &format!("{wmem}\n"))?;
    Ok(f)
}

#[test]
fn t28_aerons_defaults_fit_a_stock_kernel() -> R {
    let f = limits("t28-default", "212992", "212992")?;
    let v = t28_socket_buffers(&f.host(), env(&[]));
    assert_eq!(v.len(), 2, "{v:#?}");
    assert!(v.iter().all(|f| f.id == "T28"), "{v:#?}");
    assert!(
        v.iter().all(|f| !f.is_finding() && !f.is_unknown()),
        "{v:#?}"
    );
    has(&v[0], &["131072", "212992", "so-rcvbuf"]);
    has(&v[1], &["kernel's default"]);
    Ok(())
}

#[test]
fn t28_warns_when_a_buffer_aeron_asks_for_is_above_the_limit() -> R {
    let f = limits("t28-clamped", "212992", "212992")?;
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "2m"),
            ("AERON_SOCKET_SO_SNDBUF", "4096k"),
        ]),
    );
    assert!(v.iter().all(Finding::is_warning), "{v:#?}");
    has(&v[0], &["2097152", "212992", "net.core.rmem_max=2097152"]);
    has(&v[1], &["4194304", "net.core.wmem_max=4194304"]);
    Ok(())
}

#[test]
fn t28_a_limit_equal_to_the_buffer_is_enough() -> R {
    let f = limits("t28-equal", "2097152", "2097152")?;
    let v = t28_socket_buffers(&f.host(), env(&[("AERON_SOCKET_SO_RCVBUF", "2M")]));
    assert!(!v[0].is_finding() && !v[0].is_unknown(), "{v:#?}");
    Ok(())
}

#[test]
fn t28_cannot_tell_without_the_sysctl_or_a_readable_size() -> R {
    // A pod's own network namespace without net.core: absent is not "ok".
    let f = pod("t28-pod")?;
    let v = t28_socket_buffers(&f.host(), env(&[]));
    unknown_with(&v[0], "rmem_max");
    let f = limits("t28-bad", "garbage", "212992")?;
    unknown_with(&t28_socket_buffers(&f.host(), env(&[]))[0], "rmem_max");
    let v = t28_socket_buffers(&f.host(), env(&[("AERON_SOCKET_SO_RCVBUF", "lots")]));
    unknown_with(&v[0], "AERON_SOCKET_SO_RCVBUF");
    Ok(())
}

/// The kernel doubles what it grants, so a buffer cut to the limit reads back
/// above the size asked and the driver says nothing: still a warning.
#[test]
fn t28_warns_when_the_cut_buffer_would_read_back_large_enough() -> R {
    let f = limits("t28-silent-cut", "212992", "212992")?;
    let v = t28_socket_buffers(&f.host(), env(&[("AERON_SOCKET_SO_RCVBUF", "300000")]));
    assert!(v[0].is_warning(), "{v:#?}");
    Ok(())
}

#[test]
fn t28_says_when_it_assumed_aerons_default() -> R {
    let f = limits("t28-assumed", "4194304", "4194304")?;
    for v in t28_socket_buffers(&f.host(), env(&[])) {
        has(&v, &["unset here, default assumed", "properties file"]);
    }
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "1m"),
            ("AERON_SOCKET_SO_SNDBUF", "0"),
        ]),
    );
    for v in v {
        assert!(!v.message.contains("unset here"), "{v}");
        has(&v, &["properties file"]);
    }
    Ok(())
}

#[test]
fn t28_clamps_a_size_as_aeron_does() -> R {
    let f = limits("t28-clamp", "212992", "212992")?;
    let v = t28_socket_buffers(&f.host(), env(&[("AERON_SOCKET_SO_RCVBUF", "4g")]));
    has(&v[0], &["2147483647", "net.core.rmem_max=2147483647"]);
    Ok(())
}

/// The driver compares its initial window with the `SO_RCVBUF` it reads back,
/// which Linux doubles, and its MTU with `SO_SNDBUF`; above it, no start.
#[test]
fn t28_warns_when_the_driver_would_refuse_to_start() -> R {
    let f = limits("t28-refuses", "212992", "212992")?;
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "32k"),
            ("AERON_SOCKET_SO_SNDBUF", "2k"),
            ("AERON_MTU_LENGTH", "8192"),
        ]),
    );
    assert!(v.iter().all(Finding::is_warning), "{v:#?}");
    has(
        &v[0],
        &[
            "refuses to start",
            "AERON_RCV_INITIAL_WINDOW_LENGTH",
            "131072",
            "65536",
        ],
    );
    has(&v[1], &["refuses to start", "AERON_MTU_LENGTH", "8192"]);
    // The node's limits are already high enough: never advise lowering one.
    assert!(v.iter().all(|f| !f.message.contains("sysctl -w")), "{v:#?}");
    // A limit below half the window does it too, whatever was asked.
    let f = limits("t28-refuses-limit", "32768", "212992")?;
    let v = t28_socket_buffers(&f.host(), env(&[]));
    has(&v[0], &["refuses to start", "net.core.rmem_max=131072"]);
    Ok(())
}

/// The live test names only the two socket-buffer variables: a size given for
/// them must not leak into the window or the MTU, or every host would be told
/// its driver refuses to start. Giving the window the same size does it.
#[test]
fn t28_a_size_for_the_buffers_alone_does_not_make_the_driver_refuse() -> R {
    let f = limits("t28-buffers-only", "262144", "262144")?;
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "1m"),
            ("AERON_SOCKET_SO_SNDBUF", "1m"),
        ]),
    );
    assert!(v.iter().all(Finding::is_warning), "{v:#?}");
    for v in &v {
        assert!(!v.message.contains("refuses to start"), "{v}");
        has(v, &["cuts the buffer down"]);
    }
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "1m"),
            ("AERON_RCV_INITIAL_WINDOW_LENGTH", "1m"),
        ]),
    );
    has(
        &v[0],
        &["refuses to start", "AERON_RCV_INITIAL_WINDOW_LENGTH"],
    );
    Ok(())
}

#[test]
fn t28_a_granted_buffer_as_large_as_the_need_starts() -> R {
    let f = limits("t28-starts", "212992", "212992")?;
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "64k"),
            ("AERON_SOCKET_SO_SNDBUF", "4k"),
            ("AERON_MTU_LENGTH", "8192"),
        ]),
    );
    assert!(v.iter().all(|f| !f.is_finding()), "{v:#?}");
    let v = t28_socket_buffers(
        &f.host(),
        env(&[
            ("AERON_SOCKET_SO_RCVBUF", "32k"),
            ("AERON_RCV_INITIAL_WINDOW_LENGTH", "64k"),
            // Below the kernel's smallest send buffer, which holds it.
            ("AERON_SOCKET_SO_SNDBUF", "1"),
        ]),
    );
    assert!(v.iter().all(|f| !f.is_finding()), "{v:#?}");
    let v = t28_socket_buffers(
        &f.host(),
        env(&[("AERON_RCV_INITIAL_WINDOW_LENGTH", "wide")]),
    );
    unknown_with(&v[0], "AERON_RCV_INITIAL_WINDOW_LENGTH");
    Ok(())
}

// ---------------------------------------------------------------- T29

/// `/proc/net/snmp` as Linux 7.2 prints it, with `errors` `RcvbufErrors`.
fn snmp(name: &str, errors: u64) -> Made {
    let f = Fixture::empty(name)?;
    f.file(
        "/proc/net/snmp",
        &format!(
            "Ip: Forwarding DefaultTTL\nIp: 1 64\n\
             Udp: InDatagrams NoPorts InErrors OutDatagrams RcvbufErrors SndbufErrors InCsumErrors IgnoredMulti MemErrors\n\
             Udp: 900 2 {errors} 800 {errors} 0 0 5 0\n\
             UdpLite: InDatagrams NoPorts\nUdpLite: 0 0\n"
        ),
    )?;
    Ok(f)
}

#[test]
fn t29_is_ok_with_no_receive_buffer_error() -> R {
    let f = snmp("t29-ok", 0)?;
    let v = t29_udp_rcvbuf_errors(&f.host());
    assert_eq!(v.id, "T29");
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    Ok(())
}

#[test]
fn t29_reports_the_count_as_information() -> R {
    let f = snmp("t29-errors", 54383)?;
    let v = t29_udp_rcvbuf_errors(&f.host());
    // A count since the namespace was made, not a setting: never refuses a start.
    assert!(v.is_finding() && v.severity == Severity::Info, "{v}");
    has(&v, &["54383", "network namespace", "T28"]);
    Ok(())
}

#[test]
fn t29_counts_ipv6_too() -> R {
    let f = snmp("t29-v6", 0)?;
    f.file(
        "/proc/net/snmp6",
        "Udp6InDatagrams \t10\nUdp6RcvbufErrors                \t7\n",
    )?;
    let v = t29_udp_rcvbuf_errors(&f.host());
    assert!(v.is_finding(), "{v}");
    has(&v, &["7 over IPv6"]);
    Ok(())
}

#[test]
fn t29_cannot_tell_without_the_counter() -> R {
    let f = Fixture::empty("t29-none")?;
    unknown_with(&t29_udp_rcvbuf_errors(&f.host()), "/proc/net");
    f.file("/proc/net/snmp", "Udp: InDatagrams\nUdp: 1\n")?;
    unknown_with(&t29_udp_rcvbuf_errors(&f.host()), "RcvbufErrors");
    f.file("/proc/net/snmp", "Udp: RcvbufErrors\nUdp: x\n")?;
    unknown_with(&t29_udp_rcvbuf_errors(&f.host()), "RcvbufErrors");
    let f = snmp("t29-bad-v6", 0)?;
    f.file("/proc/net/snmp6", "Udp6RcvbufErrors \tx\n")?;
    unknown_with(&t29_udp_rcvbuf_errors(&f.host()), "Udp6RcvbufErrors");
    Ok(())
}

// ---------------------------------------------------------------- T30

/// `/proc/<pid>/stat` for a process named `comm` with `flags` (field 9).
fn process(f: &Fixture, pid: u32, comm: &str, flags: u64) -> R {
    f.file(
        &format!("/proc/{pid}/stat"),
        &format!("{pid} ({comm}) S 1 1 1 0 -1 {flags} 0 0\n"),
    )?;
    Ok(())
}

const PF_KTHREAD: u64 = 0x0020_0000;

/// The busy-spinning CPUs 2 and 3.
fn hot() -> HotSet {
    HotSet::new().with(2, Role::Loop).with(3, Role::Loop)
}

/// A running irqbalance, with the boot's isolated list as `isolated`.
fn irqbalance_on(name: &str, isolated: &str) -> Made {
    let f = Fixture::empty(name)?;
    process(&f, 2, "kthreadd", PF_KTHREAD)?;
    process(&f, 812, "irqbalance", 0)?;
    f.file("/sys/devices/system/cpu/isolated", &format!("{isolated}\n"))?;
    Ok(f)
}

/// irqbalance leaves the boot's isolated CPUs alone, so with every hot CPU
/// among them it is information and `require` does not refuse.
#[test]
fn t30_only_informs_when_every_hot_cpu_is_isolated() -> R {
    let f = irqbalance_on("t30-isolated", "2-7")?;
    let v = t30_irqbalance(&f.host(), &hot());
    assert!(v.is_finding() && v.severity == Severity::Info, "{v}");
    has(&v, &["pid 812", "isolated", "2-3"]);
    assert!(HostCheckPolicy::Require.refusal(&[v]).is_none());
    Ok(())
}

#[test]
fn t30_warns_unless_every_hot_cpu_is_boot_isolated() -> R {
    // CPU 3 is not isolated.
    let f = irqbalance_on("t30-partly", "2")?;
    assert!(t30_irqbalance(&f.host(), &hot()).is_warning());
    // No hot CPU named: nothing is proven.
    let f = irqbalance_on("t30-no-hot", "2-7")?;
    assert!(t30_irqbalance(&f.host(), &HotSet::new()).is_warning());
    // A cgroup partition is not in the list irqbalance reads.
    let f = irqbalance_on("t30-partition", "")?;
    f.file("/sys/fs/cgroup/cpuset.cpus.isolated", "2-3\n")?;
    assert!(t30_irqbalance(&f.host(), &hot()).is_warning());
    Ok(())
}

#[test]
fn t30_warns_when_irqbalance_runs() -> R {
    let f = Fixture::empty("t30-runs")?;
    process(&f, 2, "kthreadd", PF_KTHREAD)?;
    process(&f, 812, "irqbalance", 0)?;
    let v = t30_irqbalance(&f.host(), &hot());
    assert_eq!(v.id, "T30");
    assert!(v.is_warning(), "{v}");
    has(&v, &["pid 812", "systemctl disable --now irqbalance", "T2"]);
    // The check refuses any running irqbalance, so it offers no way to keep it.
    assert!(!v.to_string().contains("IRQBALANCE_BANNED"), "{v}");
    Ok(())
}

#[test]
fn t30_ignores_a_dead_irqbalance() -> R {
    let f = Fixture::empty("t30-zombie")?;
    process(&f, 2, "kthreadd", PF_KTHREAD)?;
    f.file("/proc/812/stat", "812 (irqbalance) Z 1 1 1 0 -1 0 0 0\n")?;
    let v = t30_irqbalance(&f.host(), &hot());
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    Ok(())
}

#[test]
fn t30_is_ok_only_when_the_hosts_tasks_are_visible() -> R {
    let f = Fixture::empty("t30-none")?;
    process(&f, 2, "kthreadd", PF_KTHREAD)?;
    process(&f, 90, "sshd", 0)?;
    let v = t30_irqbalance(&f.host(), &hot());
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    // A pod's own PID namespace: no kernel thread, so nothing is proven.
    let f = Fixture::empty("t30-pid-ns")?;
    process(&f, 1, "app", 0)?;
    unknown_with(&t30_irqbalance(&f.host(), &hot()), "PID namespace");
    // Seen is seen, whatever else is hidden.
    process(&f, 7, "irqbalance", 0)?;
    assert!(t30_irqbalance(&f.host(), &hot()).is_warning());
    Ok(())
}

#[test]
fn t30_cannot_tell_when_a_task_cannot_be_read() -> R {
    let f = Fixture::empty("t30-unreadable")?;
    process(&f, 2, "kthreadd", PF_KTHREAD)?;
    f.dir("/proc/55/stat")?;
    unknown_with(&t30_irqbalance(&f.host(), &hot()), "could not be read");
    unknown_with(
        &t30_irqbalance(&Fixture::empty("t30-no-proc")?.host(), &hot()),
        "/proc",
    );
    Ok(())
}

// ---------------------------------------------------------------- T31

/// `ethtool -S` on an ENA interface.
fn ena_stats(pps: u64) -> String {
    format!(
        "NIC statistics:\n     tx_timeout: 0\n     bw_in_allowance_exceeded: 0\n     \
         bw_out_allowance_exceeded: 0\n     pps_allowance_exceeded: {pps}\n     \
         conntrack_allowance_exceeded: 0\n     linklocal_allowance_exceeded: 0\n     \
         conntrack_allowance_available: 136812\n     queue_0_tx_cnt: 4\n"
    )
}

#[test]
fn t31_reports_an_exceeded_allowance_as_information() -> R {
    let f = c9g_tuned("t31-exceeded")?;
    let v = t31_ena_allowance(&f.host(), "ens6", |_| Ok(ena_stats(4935)));
    assert_eq!(v.id, "T31");
    assert!(v.is_finding() && v.severity == Severity::Info, "{v}");
    has(&v, &["ens6", "pps_allowance_exceeded 4935"]);
    assert!(!v.message.contains("bw_in_allowance_exceeded"), "{v}");
    Ok(())
}

#[test]
fn t31_is_ok_when_every_counter_is_zero() -> R {
    let f = c9g_tuned("t31-zero")?;
    let mut asked = String::new();
    let v = t31_ena_allowance(&f.host(), "ens6", |i| {
        i.clone_into(&mut asked);
        Ok(ena_stats(0))
    });
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    assert_eq!(asked, "ens6");
    has(
        &v,
        &["pps_allowance_exceeded", "conntrack_allowance_exceeded"],
    );
    Ok(())
}

#[test]
fn t31_cannot_tell_without_the_counters() -> R {
    let f = c9g_tuned("t31-none")?;
    let v = t31_ena_allowance(&f.host(), "ens6", |_| {
        Ok("NIC statistics:\n     tx_timeout: 0\n".to_owned())
    });
    unknown_with(&v, "allowance_exceeded");
    let v = t31_ena_allowance(&f.host(), "ens6", |_| Err("ethtool: not found".to_owned()));
    unknown_with(&v, "ethtool: not found");
    let v = t31_ena_allowance(&f.host(), "ens6", |_| {
        Ok("     pps_allowance_exceeded: x\n".to_owned())
    });
    unknown_with(&v, "pps_allowance_exceeded");
    // A pod's veth: the ENA is not visible from here.
    let f = pod("t31-pod")?;
    let v = t31_ena_allowance(&f.host(), "eth0", |_| Ok(ena_stats(0)));
    unknown_with(&v, "veth");
    Ok(())
}

#[test]
fn t31_does_not_apply_to_another_driver() -> R {
    let f = common::azure("t31-mana")?;
    let v = t31_ena_allowance(&f.host(), "enP30832s1", |_| Err("asked".to_owned()));
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    has(&v, &["mana"]);
    Ok(())
}

/// `bond0` over two ENA devices (`ens5`, `ens6`).
fn ena_bond(name: &str) -> Made {
    let f = Fixture::empty(name)?;
    f.pci("0000:00:05.0", "ena", -1, &[])?
        .pci("0000:00:06.0", "ena", -1, &[])?
        .netdev("ens5", 2, Some(("pci", "0000:00:05.0")))?
        .netdev("ens6", 3, Some(("pci", "0000:00:06.0")))?
        .link("/sys/class/net/bond0/lower_ens5", "../ens5")?
        .link("/sys/class/net/bond0/lower_ens6", "../ens6")?;
    Ok(f)
}

/// A bond of two ENA devices where one `ethtool` call fails: the other
/// device's positive count is still shown, and the failing device is
/// reported as skipped, not dropped with it.
#[test]
fn one_failing_ethtool_call_keeps_the_other_devices_count() -> R {
    let f = ena_bond("t31-count-and-fail")?;
    let v = t31_ena_allowance(&f.host(), "bond0", |name| match name {
        "ens5" => Ok("rx_allowance_exceeded: 4935\n".to_owned()),
        _ => Err("ethtool: not found".to_owned()),
    });
    assert!(v.is_finding(), "{v}");
    assert!(v.message.contains("4935"), "{v}");
    assert!(v.message.contains("ens6"), "{v}");
    Ok(())
}

/// No device showed a positive count and one could not be read: the
/// answer is unknown (a default run prints it), with the zero counts and
/// the failure, not an ok line that hides the skipped device.
#[test]
fn a_zero_count_and_a_failing_device_is_unknown() -> R {
    let f = ena_bond("t31-zero-and-fail")?;
    let v = t31_ena_allowance(&f.host(), "bond0", |name| match name {
        "ens5" => Ok("rx_allowance_exceeded: 0\n".to_owned()),
        _ => Err("ethtool: not found".to_owned()),
    });
    assert!(v.is_unknown(), "{v}");
    let text = v.to_string();
    assert!(text.contains("ens5"), "{text}");
    assert!(text.contains("rx_allowance_exceeded"), "{text}");
    assert!(text.contains("ens6: ethtool: not found"), "{text}");
    Ok(())
}

/// Statistics that cannot be parsed on one device count as that device
/// failing: a zero on the other is not enough for an ok.
#[test]
fn a_zero_count_and_malformed_statistics_is_unknown() -> R {
    let f = ena_bond("t31-zero-and-malformed")?;
    let v = t31_ena_allowance(&f.host(), "bond0", |name| match name {
        "ens5" => Ok("rx_allowance_exceeded: 0\n".to_owned()),
        _ => Ok("rx_allowance_exceeded: many\n".to_owned()),
    });
    assert!(v.is_unknown(), "{v}");
    let text = v.to_string();
    assert!(
        text.contains("ens6: rx_allowance_exceeded is not a number"),
        "{text}"
    );
    Ok(())
}

#[test]
fn every_failing_ethtool_call_is_unknown() -> R {
    let f = ena_bond("t31-all-fail")?;
    let v = t31_ena_allowance(&f.host(), "bond0", |_| Err("ethtool: not found".to_owned()));
    assert!(v.is_unknown(), "{v}");
    let text = v.to_string();
    assert!(text.contains("ens5: ethtool: not found"), "{text}");
    assert!(text.contains("ens6: ethtool: not found"), "{text}");
    Ok(())
}

/// Every device read, none over its allowance: ok.
#[test]
fn every_device_read_and_clean_is_ok() -> R {
    let f = ena_bond("t31-all-clean")?;
    let v = t31_ena_allowance(&f.host(), "bond0", |_| {
        Ok("rx_allowance_exceeded: 0\n".to_owned())
    });
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    Ok(())
}

// ---------------------------------------------------------------- T32

fn mtu(name: &str, value: &str) -> Made {
    let f = c9g_tuned(name)?;
    f.file("/sys/class/net/ens6/mtu", &format!("{value}\n"))?;
    Ok(f)
}

#[test]
fn t32_warns_when_aerons_datagram_does_not_fit_the_interface() -> R {
    let f = mtu("t32-fragments", "1500")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", "8k")]));
    assert_eq!(v.id, "T32");
    assert!(v.is_warning(), "{v}");
    has(&v, &["8192", "1500", "fragment", "AERON_MTU_LENGTH"]);
    // 1472 + 28 fits 1500 exactly, and not an MTU one byte smaller.
    let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", "1472")]));
    assert!(!v.is_warning(), "{v}");
    let f = mtu("t32-one-short", "1499")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", "1472")]));
    assert!(v.is_warning(), "{v}");
    has(&v, &["fragment"]);
    Ok(())
}

#[test]
fn t32_warns_of_an_mtu_length_the_driver_refuses() -> R {
    let f = mtu("t32-refused", "9001")?;
    // Not a multiple of 32; and below 32, which Aeron raises to 32, the
    // header's own size.
    for (set, read) in [("1000", "1000"), ("16", "32")] {
        let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", set)]));
        assert!(v.is_warning(), "{v}");
        has(&v, &[read, "refuses to start", "multiple of 32"]);
    }
    Ok(())
}

#[test]
fn t32_clamps_the_mtu_length_as_aeron_does() -> R {
    let f = mtu("t32-clamp", "65535")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", "100000")]));
    assert!(!v.is_warning() && !v.is_unknown(), "{v}");
    has(&v, &["65504"]);
    Ok(())
}

#[test]
fn t32_says_when_it_assumed_aerons_default() -> R {
    let f = mtu("t32-assumed", "9001")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[]));
    has(&v, &["unset here, default assumed", "properties file"]);
    let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", "8960")]));
    assert!(!v.message.contains("unset here"), "{v}");
    has(&v, &["properties file"]);
    Ok(())
}

#[test]
fn t32_informs_of_jumbo_frames_on_ena_only() -> R {
    let f = mtu("t32-ena-1500", "1500")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[]));
    assert!(v.is_finding() && v.severity == Severity::Info, "{v}");
    has(&v, &["9001", "ip link set dev ens6 mtu 9001"]);
    let f = mtu("t32-ena-jumbo", "9001")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[]));
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    has(&v, &["1408", "path"]);
    // A pod's veth has an MTU too, and no driver to ask about jumbo frames.
    let f = pod("t32-pod")?;
    f.file("/sys/class/net/eth0/mtu", "1500\n")?;
    let v = t32_mtu(&f.host(), "eth0", env(&[]));
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    Ok(())
}

#[test]
fn t32_cannot_tell_without_the_mtu_or_a_readable_size() -> R {
    let f = c9g_tuned("t32-no-mtu")?;
    unknown_with(&t32_mtu(&f.host(), "ens6", env(&[])), "mtu");
    unknown_with(&t32_mtu(&f.host(), "none0", env(&[])), "none0");
    let f = mtu("t32-bad-env", "1500")?;
    let v = t32_mtu(&f.host(), "ens6", env(&[("AERON_MTU_LENGTH", "big")]));
    unknown_with(&v, "AERON_MTU_LENGTH");
    Ok(())
}

// ---------------------------------------------------------------- bond, VLAN

/// A bond over the ENA `ens6`: the device is below, not on it.
#[test]
fn t31_and_t32_look_below_a_bond_for_ena() -> R {
    let f = mtu("t31-bond", "9001")?;
    f.netdev("bond0", 9, None)?
        .link("/sys/class/net/bond0/lower_ens6", "../ens6")?
        .file("/sys/class/net/bond0/mtu", "1500\n")?;
    let mut asked = Vec::new();
    let v = t31_ena_allowance(&f.host(), "bond0", |i| {
        asked.push(i.to_owned());
        Ok(ena_stats(4935))
    });
    assert!(v.is_finding(), "{v}");
    assert_eq!(asked, ["ens6"]);
    has(&v, &["ens6", "pps_allowance_exceeded 4935"]);
    let v = t32_mtu(&f.host(), "bond0", env(&[]));
    assert!(v.is_finding() && v.severity == Severity::Info, "{v}");
    has(&v, &["bond0", "9001"]);
    Ok(())
}

// ---------------------------------------------------------------- K8

/// Under `hostNetwork` a tunnel is virtual too, and the pod already sees the
/// node's NIC: the fix is to use it, not to set `hostNetwork`.
#[test]
fn k8_points_at_the_device_nic_a_pod_already_sees() -> R {
    let f = pod("k8-host-network")?;
    f.netdev("ens5", 2, Some(("pci", "0000:00:05.0")))?
        .netdev("wg0", 8, None)?;
    let v = k8(&f, Some(interface("wg0")))?;
    assert!(v.is_warning(), "{v}");
    has(&v, &["wg0", "ens5", "already"]);
    assert!(!v.message.contains("Fix (pod spec)"), "{v}");
    Ok(())
}

/// K8 for a pod that names `nic`.
fn k8(f: &Fixture, nic: Option<Nic>) -> Result<Finding, Box<dyn std::error::Error>> {
    f.dir("/var/run/secrets/kubernetes.io/serviceaccount")?;
    let mut needs = Needs::new(Thread::Current, Role::Loop);
    if let Some(nic) = nic {
        needs = needs.with_nic(nic);
    }
    let hot = HotSet::new().with(2, Role::Loop);
    k8s_checks(&f.host(), &hot, &needs)
        .into_iter()
        .find(|f| f.id == "K8")
        .ok_or_else(|| "no K8".into())
}

fn interface(name: &str) -> Nic {
    Nic::Interface(name.to_owned())
}

#[test]
fn k8_warns_when_the_pods_data_nic_is_virtual() -> R {
    let f = pod("k8-veth")?;
    let v = k8(&f, Some(interface("eth0")))?;
    assert!(v.is_warning(), "{v}");
    has(&v, &["eth0", "veth", "hostNetwork", "pod spec"]);
    Ok(())
}

#[test]
fn k8_is_ok_on_a_device_a_device_below_or_no_nic() -> R {
    let f = debian_default("k8-device")?;
    for nic in [
        Some(interface("ens5")),
        Some(Nic::Pci("0000:00:05.0".to_owned())),
        None,
    ] {
        let v = k8(&f, nic)?;
        assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    }
    // A bond or VLAN has no device itself, only below it.
    f.netdev("bond0", 9, None)?
        .link("/sys/class/net/bond0/lower_ens5", "../ens5")?;
    let v = k8(&f, Some(interface("bond0")))?;
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    Ok(())
}

/// `hv_netvsc` with no VF: its device is on `VMBus`, not PCI, and is a device.
#[test]
fn k8_is_ok_on_a_device_that_is_not_pci() -> R {
    let f = common::azure("k8-vmbus")?;
    let v = k8(&f, Some(interface("eth3")))?;
    assert!(!v.is_finding() && !v.is_unknown(), "{v}");
    has(&v, &["eth3", "has a device behind it"]);
    Ok(())
}

#[test]
fn k8_cannot_tell_for_an_interface_that_is_not_there() -> R {
    let f = pod("k8-missing")?;
    unknown_with(&k8(&f, Some(interface("ens9")))?, "ens9");
    Ok(())
}

// ---------------------------------------------------------------- T39

/// Both findings warn of the server that busy polling can slow, with the
/// cause as likely only, and say which threads matter.
const T39_SLOWS: [&str; 5] = [
    "can slow a server whose many sleeping threads share one CPU",
    "likely (not proven)",
    "may first spin for up to busy_read or busy_poll µs on the CPU another of them needs",
    "Do not turn it on, or leave it on, where many such threads share one CPU and their sockets \
     take this setting",
    "sockets on a NIC (not loopback or Unix sockets) with no SO_BUSY_POLL of their own",
];

#[test]
fn t39_informs_while_kernel_busy_polling_is_off() -> R {
    let f = debian_default("t39-off")?;
    let v = t39_busy_poll(&f.host());
    assert_eq!(v.id, "T39");
    assert!(v.is_finding(), "{v}");
    assert_eq!(v.severity, Severity::Info);
    has(
        &v,
        &[
            "net.core.busy_read is 0",
            "SO_BUSY_POLL",
            "sysctl -w net.core.busy_read=50 net.core.busy_poll=50",
            "AERON_UDP_CHANNEL_TRANSPORT_POLLER_ITERATION_THRESHOLD",
        ],
    );
    has(&v, &T39_SLOWS);
    Ok(())
}

/// The sysctl alone does not make a driver with many sockets busy-poll, so
/// the line still prints.
#[test]
fn t39_keeps_the_epoll_caveat_when_busy_read_is_set() -> R {
    let f = debian_default("t39-on")?;
    f.busy_poll(50, 0)?;
    let v = t39_busy_poll(&f.host());
    assert!(v.is_finding(), "{v}");
    assert_eq!(v.severity, Severity::Info);
    has(
        &v,
        &[
            "net.core.busy_read is 50",
            "more than 5 sockets",
            "AERON_UDP_CHANNEL_TRANSPORT_POLLER_ITERATION_THRESHOLD",
        ],
    );
    has(&v, &T39_SLOWS);
    Ok(())
}

/// As N2: busy polling is not suggested on Graviton.
#[test]
fn t39_is_ok_with_busy_polling_off_on_graviton() -> R {
    let v = t39_busy_poll(&c9g_tuned("t39-graviton")?.host());
    assert_eq!(v.status, Status::Ok, "{v}");
    has(&v, &["Graviton"]);
    Ok(())
}

/// The sysctls exist only in the host's network namespace.
#[test]
fn t39_cannot_tell_in_a_pods_network_namespace() -> R {
    let v = t39_busy_poll(&pod("t39-pod")?.host());
    unknown_with(&v, "busy_read");
    Ok(())
}

// ---------------------------------------------------------------- require

#[test]
fn an_unreadable_network_subsystem_does_not_stop_require() {
    for id in ["T28", "T29", "T30", "T31", "T32", "T39"] {
        assert!(!unknown_stops_require(id), "{id}");
    }
    // K8 proves a property of this pod, so an unproven one blocks.
    assert!(unknown_stops_require("K8"));
}
