//! T21 (TCP autocorking) and T33 (TCP slow start after idle) against fixture
//! trees with enabled, disabled and unreadable sysctls.
#![allow(missing_docs)]

mod common;

use common::{Fixture, c7i_tuned};
use ergon_tune::{
    HostCheckPolicy, Severity, Status, t21_tcp_autocorking, t33_tcp_slow_start_after_idle,
    unknown_stops_require,
};

type R = Result<(), Box<dyn std::error::Error>>;

const AUTOCORK: &str = "/proc/sys/net/ipv4/tcp_autocorking";
const SLOW_START_AFTER_IDLE: &str = "/proc/sys/net/ipv4/tcp_slow_start_after_idle";

fn with(name: &str, value: &str) -> Result<Fixture, Box<dyn std::error::Error>> {
    let f = c7i_tuned(name)?;
    f.file(AUTOCORK, value)?;
    Ok(f)
}

#[test]
fn t21_warns_while_autocorking_is_on_for_latency_sensitive_tcp() -> R {
    let f = with("t21-warn", "1\n")?;
    let v = t21_tcp_autocorking(&f.host(), true);
    assert_eq!(v.id, "T21");
    assert!(v.is_warning(), "{v}");
    for part in [
        "net.ipv4.tcp_autocorking is 1",
        "TCP_NODELAY",
        // why it matters with a deep-sleeping IRQ CPU
        "that completion waits for its wake",
        // the fix, where it applies, and Kubernetes
        "sysctl -w net.ipv4.tcp_autocorking=0",
        "network namespace",
        "securityContext.sysctls",
        "--allowed-unsafe-sysctls",
        "hostNetwork",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    assert!(v.evidence.contains("tcp_should_autocork"), "{}", v.evidence);
    Ok(())
}

#[test]
fn t21_only_informs_a_caller_without_latency_sensitive_tcp() -> R {
    let f = with("t21-info", "1\n")?;
    let v = t21_tcp_autocorking(&f.host(), false);
    assert!(v.is_finding(), "{v}");
    assert_eq!(v.severity, Severity::Info, "{v}");
    Ok(())
}

#[test]
fn t21_is_ok_when_off_or_absent() -> R {
    let f = with("t21-off", "0\n")?;
    let v = t21_tcp_autocorking(&f.host(), true);
    assert_eq!(v.status, Status::Ok, "{v}");
    // A kernel before 3.14: no such sysctl, its directory there.
    f.remove(AUTOCORK)?;
    let v = t21_tcp_autocorking(&f.host(), true);
    assert_eq!(v.status, Status::Ok, "{v}");
    assert!(v.message.contains("no tcp_autocorking"), "{v}");
    Ok(())
}

#[test]
fn t21_is_unknown_when_unreadable_never_a_warning() -> R {
    let f = with("t21-bad", "yes\n")?;
    let v = t21_tcp_autocorking(&f.host(), true);
    assert!(v.is_unknown(), "{v}");
    // No /proc/sys/net/ipv4 at all.
    let f = c7i_tuned("t21-none")?;
    let v = t21_tcp_autocorking(&f.host(), true);
    assert!(v.is_unknown(), "{v}");
    // The network namespace's setting, not a property of this process's
    // CPUs: an unknown never stops a `require` start.
    assert!(!unknown_stops_require("T21"));
    Ok(())
}

#[test]
fn t33_warns_when_slow_start_after_idle_is_on() -> R {
    let f = Fixture::empty("t33-warn")?;
    f.file(SLOW_START_AFTER_IDLE, "1\n")?;
    let v = t33_tcp_slow_start_after_idle(&f.host(), true);
    assert_eq!(v.id, "T33");
    assert!(v.is_warning(), "{v}");
    assert!(
        HostCheckPolicy::Require
            .refusal(std::slice::from_ref(&v))
            .is_some()
    );
    for part in [
        "net.ipv4.tcp_slow_start_after_idle is 1",
        "initial congestion window",
        "first larger send",
        "sysctl -w net.ipv4.tcp_slow_start_after_idle=0",
        "network namespace",
        "securityContext.sysctls",
        "name net.ipv4.tcp_slow_start_after_idle, value \"0\"",
        "hostNetwork",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    Ok(())
}

#[test]
fn t33_only_informs_a_caller_without_latency_sensitive_tcp() -> R {
    let f = Fixture::empty("t33-info")?;
    f.file(SLOW_START_AFTER_IDLE, "1\n")?;
    let v = t33_tcp_slow_start_after_idle(&f.host(), false);
    assert!(v.is_finding(), "{v}");
    assert_eq!(v.severity, Severity::Info, "{v}");
    assert!(HostCheckPolicy::Require.refusal(&[v]).is_none());
    Ok(())
}

#[test]
fn t33_explains_that_the_node_setting_does_not_reach_a_pod_namespace() -> R {
    let f = Fixture::empty("t33-pod-namespace")?;
    f.file(SLOW_START_AFTER_IDLE, "1\n")?;
    let v = t33_tcp_slow_start_after_idle(&f.host(), true);
    assert!(
        v.message.contains(
            "Setting it on the node does not change a pod with its own network namespace."
        ),
        "{v}"
    );
    Ok(())
}

#[test]
fn t33_is_ok_when_slow_start_after_idle_is_off() -> R {
    let f = Fixture::empty("t33-off")?;
    f.file(SLOW_START_AFTER_IDLE, "0\n")?;
    let v = t33_tcp_slow_start_after_idle(&f.host(), true);
    assert_eq!(v.status, Status::Ok, "{v}");
    Ok(())
}

#[test]
fn t33_is_unknown_when_the_sysctl_cannot_be_read() -> R {
    let f = Fixture::empty("t33-unreadable")?;
    for (value, detail) in [("yes\n", "expected 0 or 1"), ("2\n", "expected 0 or 1")] {
        f.file(SLOW_START_AFTER_IDLE, value)?;
        let v = t33_tcp_slow_start_after_idle(&f.host(), true);
        assert!(
            matches!(&v.status, Status::Unknown(reason) if reason.contains(detail)),
            "{v}"
        );
    }
    f.remove(SLOW_START_AFTER_IDLE)?;
    let v = t33_tcp_slow_start_after_idle(&f.host(), true);
    assert!(
        matches!(&v.status, Status::Unknown(reason) if reason.contains(SLOW_START_AFTER_IDLE)),
        "{v}"
    );
    Ok(())
}
