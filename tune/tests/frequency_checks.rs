//! T25, the CPU frequency governor: fixture trees that fire it (a hot CPU
//! left in `powersave`), find it fine (`performance`, or arm64's fixed
//! frequency) and cannot read it (no cpufreq at all).
#![allow(missing_docs)]

mod common;

use common::{c7i_tuned, c9g_tuned};
use ergon_tune::{Status, t25_frequency};

type R = Result<(), Box<dyn std::error::Error>>;

fn governor(f: &common::Fixture, cpu: u32, gov: &str) -> R {
    f.file(
        &format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor"),
        &format!("{gov}\n"),
    )?;
    Ok(())
}

#[test]
fn t25_warns_when_a_cpu_is_not_performance() -> R {
    let f = c7i_tuned("t25-powersave")?;
    // c7i_tuned has no cpufreq: give every online CPU a governor, one wrong.
    for c in 0..8 {
        governor(&f, c, "performance")?;
    }
    governor(&f, 3, "powersave")?;
    let v = t25_frequency(&f.host());
    assert_eq!(v.id, "T25");
    assert!(v.is_warning(), "{v}");
    for part in [
        "powersave on CPU 3",
        "cpupower frequency-set -g performance",
        "cpufreq.default_governor=performance",
        "node",
        "never the pod's",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    // `intel_pstate=` takes no governor name: the boot fix is the generic one.
    assert!(!v.message.contains("intel_pstate="), "{v}");
    assert!(v.evidence.contains("cpufreq.rst"), "{}", v.evidence);
    Ok(())
}

#[test]
fn t25_names_a_large_host_by_cpu_ranges() -> R {
    let f = c7i_tuned("t25-ranges")?;
    for c in 0..8 {
        governor(&f, c, "powersave")?;
    }
    let v = t25_frequency(&f.host());
    assert!(v.is_warning(), "{v}");
    assert!(v.message.contains("powersave on CPU 0-7"), "{v}");
    Ok(())
}

#[test]
fn t25_warns_on_arm64_with_a_governor_that_scales_down() -> R {
    // An Arm server with cpufreq (not Graviton): its governor is read, not assumed.
    let f = c9g_tuned("t25-arm-cpufreq")?;
    for c in 0..8 {
        governor(&f, c, "schedutil")?;
    }
    let v = t25_frequency(&f.host());
    assert!(v.is_warning(), "{v}");
    assert!(v.message.contains("schedutil on CPU 0-7"), "{v}");
    Ok(())
}

#[test]
fn t25_is_ok_when_every_cpu_is_performance() -> R {
    let f = c7i_tuned("t25-performance")?;
    for c in 0..8 {
        governor(&f, c, "performance")?;
    }
    let v = t25_frequency(&f.host());
    assert_eq!(v.status, Status::Ok, "{v}");
    assert!(v.message.contains("8 online CPU(s) in performance"), "{v}");
    Ok(())
}

#[test]
fn t25_is_ok_on_arm64_fixed_frequency() -> R {
    // Graviton: no cpufreq tree at all — nothing to set.
    let f = c9g_tuned("t25-graviton")?;
    let v = t25_frequency(&f.host());
    assert_eq!(v.status, Status::Ok, "{v}");
    assert!(v.message.contains("arm64: fixed frequency"), "{v}");
    Ok(())
}

#[test]
fn t25_is_unknown_without_cpufreq_on_x86() -> R {
    let f = c7i_tuned("t25-none")?;
    let v = t25_frequency(&f.host());
    assert!(v.is_unknown(), "{v}");
    assert!(v.message.contains("cannot tell"), "{v}");
    // A missing cpufreq subsystem never stops a require start.
    assert!(!ergon_tune::unknown_stops_require("T25"));
    Ok(())
}
