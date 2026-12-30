//! The network path under Aeron: the socket buffer limits (T28), UDP
//! receive-buffer errors (T29), ENA's exceeded allowances (T31), an
//! interface's MTU (T32) and kernel busy polling (T39).
//!
//! `/proc/net` answers for the network namespace of the reading process: a
//! pod's own, or the node's under `hostNetwork`. So do most of
//! `/proc/sys/net`, but not `net.core.rmem_max` and `wmem_max`: they are one
//! value for the whole kernel, read-only outside its first network namespace
//! (Linux 7.2), so T28 reads the node's from anywhere that shows them.

use crate::finding::{Finding, Severity};
use crate::host::{Host, ReadError};
use crate::net::{
    LOWER_DEPTH, busy_poll_sysctls, check_interface, interface_device, lower_interfaces, no_device,
};
use crate::platform::Platform;

const T28_EVIDENCE: &str = "Linux socket(7) (SO_RCVBUF and SO_SNDBUF are capped at rmem_max and \
     wmem_max) and net/core/sock.c (the size set is doubled, with a minimum); Aeron 1.54.4 \
     aeron_udp_channel_transport.c (a size above 0 is set on the socket) and aeron_driver.c (it \
     warns only when the size read back is below the one asked, and refuses to start when its \
     initial window is above the SO_RCVBUF read back or its MTU above SO_SNDBUF); not measured \
     here";

/// One of the two socket buffers Aeron sizes.
struct Buffer {
    var: &'static str,
    default: u64,
    option: &'static str,
    sysctl: &'static str,
    uri: &'static str,
    /// The length the driver refuses to start without room for, with its
    /// default and the range the driver holds it to.
    need_var: &'static str,
    need_default: u64,
    need_range: (u64, u64),
    /// The kernel's smallest buffer: an `sk_buff` plus 2048 bytes, twice that
    /// to send. Taken high, so that it can only miss a refusal.
    floor: u64,
}

const BUFFERS: [Buffer; 2] = [
    Buffer {
        var: "AERON_SOCKET_SO_RCVBUF",
        default: 128 * 1024,
        option: "SO_RCVBUF",
        sysctl: "rmem_max",
        uri: "so-rcvbuf",
        need_var: "AERON_RCV_INITIAL_WINDOW_LENGTH",
        need_default: 128 * 1024,
        need_range: (256, MAX_SOCKET_BUFFER),
        floor: 2560,
    },
    Buffer {
        var: "AERON_SOCKET_SO_SNDBUF",
        default: 0,
        option: "SO_SNDBUF",
        sysctl: "wmem_max",
        uri: "so-sndbuf",
        need_var: "AERON_MTU_LENGTH",
        need_default: DEFAULT_MTU,
        need_range: (FRAME_ALIGNMENT, MAX_UDP_PAYLOAD),
        floor: 5120,
    },
];

/// The largest socket buffer the driver takes (`INT32_MAX`).
const MAX_SOCKET_BUFFER: u64 = 0x7fff_ffff;

/// An Aeron size variable as the C driver parses it (`aeron_parse_size64`):
/// digits with an optional `k`, `m` or `g`; unset or empty is `None`, where
/// the driver keeps its default. The caller clamps, as the driver does.
fn aeron_size(env: &impl Fn(&str) -> Option<String>, name: &str) -> Result<Option<u64>, String> {
    let Some(text) = env(name).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, suffix) = text.split_at(end);
    let unit = match suffix.chars().next() {
        None => Some(1),
        Some('k' | 'K') => Some(1 << 10),
        Some('m' | 'M') => Some(1 << 20),
        Some('g' | 'G') => Some(1 << 30),
        Some(_) => None,
    };
    unit.and_then(|u| digits.parse::<u64>().ok()?.checked_mul(u))
        .map(Some)
        .ok_or_else(|| format!("{name} is not a size (digits with an optional k, m or g)"))
}

/// What a message says of a variable this process does not have.
const ASSUMED: &str = "unset here, default assumed";

fn socket_buffer(host: &Host, env: &impl Fn(&str) -> Option<String>, b: &Buffer) -> Finding {
    let id = "T28";
    let sev = Severity::Warn;
    let Buffer {
        var,
        default,
        option,
        sysctl,
        uri,
        ..
    } = *b;
    let cannot = || format!("cannot tell whether net.core.{sysctl} grants Aeron's {option}");
    let set = match aeron_size(env, var) {
        Ok(n) => n,
        Err(e) => return Finding::unknown(id, sev, T28_EVIDENCE, cannot(), e),
    };
    let wanted = set.map_or(default, |n| n.min(MAX_SOCKET_BUFFER));
    let unseen =
        format!("a channel's {uri}, a size set in code and a driver properties file are not seen");
    if wanted == 0 {
        let why = if set.is_none() { ASSUMED } else { "is 0 here" };
        return Finding::ok(
            id,
            sev,
            T28_EVIDENCE,
            format!(
                "{var} {why}: Aeron leaves {option} at the kernel's default, which \
                 net.core.{sysctl} does not cap ({unseen})"
            ),
        );
    }
    let path = format!("/proc/sys/net/core/{sysctl}");
    let max = match host.read_i64(&path).and_then(|n| {
        u64::try_from(n).map_err(|_| ReadError::Malformed {
            path: path.clone(),
            detail: "a negative size",
        })
    }) {
        Ok(n) => n,
        Err(e) => return Finding::unknown(id, sev, T28_EVIDENCE, cannot(), e),
    };
    let need = match aeron_size(env, b.need_var) {
        Ok(n) => n.map_or(b.need_default, |n| n.clamp(b.need_range.0, b.need_range.1)),
        Err(e) => return Finding::unknown(id, sev, T28_EVIDENCE, cannot(), e),
    };
    let granted = (wanted.min(max) * 2).max(b.floor);
    if need > granted {
        return refuses(b, wanted, max, need, granted);
    }
    if wanted <= max {
        let why = set.map_or_else(|| format!(" ({var} {ASSUMED})"), |_| String::new());
        return Finding::ok(
            id,
            sev,
            T28_EVIDENCE,
            format!(
                "Aeron asks for {option} {wanted}{why} and net.core.{sysctl} is {max} ({unseen})"
            ),
        );
    }
    Finding::found(
        id,
        sev,
        T28_EVIDENCE,
        format!(
            "Aeron asks for {option} {wanted} bytes ({var}, or its default) but net.core.{sysctl} \
             is {max}: the kernel cuts the buffer down without an error, so it holds a shorter \
             burst than configured (a full receive buffer drops datagrams: T29). The driver warns \
             only when less than half is granted. Fix (node, root): `sysctl -w \
             net.core.{sysctl}={wanted}`, kept in /etc/sysctl.d. On Kubernetes a node setting, \
             never the pod's"
        ),
    )
}

/// T28 for a buffer the driver does not start with: `need` is above what it
/// reads back.
fn refuses(b: &Buffer, wanted: u64, max: u64, need: u64, granted: u64) -> Finding {
    let Buffer {
        var,
        option,
        sysctl,
        need_var,
        ..
    } = *b;
    let limit = wanted.max(need);
    // Only ever raise the node's limit.
    let node = if max < limit {
        format!(" and, on the node, `sysctl -w net.core.{sysctl}={limit}`")
    } else {
        String::new()
    };
    Finding::found(
        "T28",
        Severity::Warn,
        T28_EVIDENCE,
        format!(
            "Aeron's driver refuses to start: {need_var} (or its default) is {need} bytes, above \
             the {granted} of {option} it reads back for {wanted} asked ({var}) with \
             net.core.{sysctl} {max}. Fix: set {var} to at least {need}{node}, or lower \
             {need_var}"
        ),
    )
}

/// T28: the kernel grants the socket buffers Aeron asks for
/// (`net.core.rmem_max` and `wmem_max`), and the driver starts with them.
///
/// `env` looks a variable up (`|n| std::env::var(n).ok()` for this process,
/// which must be the driver's environment): `AERON_SOCKET_SO_RCVBUF` and
/// `AERON_SOCKET_SO_SNDBUF`, and for the driver's start-up check
/// `AERON_RCV_INITIAL_WINDOW_LENGTH` and `AERON_MTU_LENGTH`, else Aeron's
/// defaults. One result each. A buffer of 0 (the kernel's default size) is
/// not checked against the window or the MTU. Sizes set per channel or in
/// code are not seen. A sysctl that cannot be read is unknown.
#[must_use]
pub fn t28_socket_buffers(host: &Host, env: impl Fn(&str) -> Option<String>) -> Vec<Finding> {
    BUFFERS
        .iter()
        .map(|b| socket_buffer(host, &env, b))
        .collect()
}

const T29_EVIDENCE: &str = "Linux net/ipv4/udp.c and net/ipv6/udp.c (RcvbufErrors counts a \
     datagram dropped because the socket's receive buffer could not take it), as /proc/net/snmp \
     and snmp6 report it; not measured here";

const SNMP: &str = "/proc/net/snmp";
const SNMP6: &str = "/proc/net/snmp6";

/// `RcvbufErrors` over IPv4 and over IPv6 (0 with no IPv6).
fn rcvbuf_errors(host: &Host) -> Result<(u64, u64), ReadError> {
    let malformed = |path: &str, detail| ReadError::Malformed {
        path: path.to_owned(),
        detail,
    };
    let text = host.read(SNMP)?;
    let mut udp = text.lines().filter_map(|l| l.strip_prefix("Udp:"));
    let v4 = udp
        .next()
        .zip(udp.next())
        .and_then(|(names, values)| {
            names
                .split_whitespace()
                .zip(values.split_whitespace())
                .find(|(n, _)| *n == "RcvbufErrors")?
                .1
                .parse()
                .ok()
        })
        .ok_or_else(|| malformed(SNMP, "no Udp RcvbufErrors count"))?;
    let v6 = match host.read_optional(SNMP6)? {
        None => 0,
        Some(text) => text
            .lines()
            .find_map(|l| l.strip_prefix("Udp6RcvbufErrors"))
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| malformed(SNMP6, "no Udp6RcvbufErrors count"))?,
    };
    Ok((v4, v6))
}

/// T29: no UDP datagram has been dropped on a full socket receive buffer in
/// this network namespace.
///
/// Information, not a warning: the count is every socket's since the
/// namespace was made, so it says it happened, not that it still does. In a
/// pod without `hostNetwork` it counts the pod's own sockets only.
#[must_use]
pub fn t29_udp_rcvbuf_errors(host: &Host) -> Finding {
    let id = "T29";
    let sev = Severity::Info;
    let (v4, v6) = match rcvbuf_errors(host) {
        Ok(n) => n,
        Err(e) => {
            return Finding::unknown(
                id,
                sev,
                T29_EVIDENCE,
                "cannot tell whether UDP receive buffers have overflowed".to_owned(),
                e,
            );
        }
    };
    if v4 == 0 && v6 == 0 {
        return Finding::ok(
            id,
            sev,
            T29_EVIDENCE,
            "no UDP receive-buffer error in this network namespace".to_owned(),
        );
    }
    Finding::found(
        id,
        sev,
        T29_EVIDENCE,
        format!(
            "{v4} UDP datagrams over IPv4 and {v6} over IPv6 were dropped on a full receive \
             buffer since this network namespace was made (every socket in it, not only Aeron's). \
             Fix: raise the receiver's buffer (AERON_SOCKET_SO_RCVBUF, and the node's \
             net.core.rmem_max: T28) and find what kept it from reading; run this again under \
             load, as a count that still grows is the live problem"
        ),
    )
}

const T39_EVIDENCE: &str = "Linux Documentation/admin-guide/sysctl/net.rst (busy_read is the \
     default SO_BUSY_POLL), net/core/sock.c (a socket takes it when it is made), net/core/dev.c (a \
     blocking read polls until data comes or its time is up, and only then sleeps) and \
     fs/eventpoll.c (epoll_wait with no timeout returns before it busy-polls, 6.8 to 6.18); Aeron \
     1.54.4 aeron_udp_transport_poller.c (epoll_wait above 5 sockets; no SO_BUSY_POLL in the \
     driver); AWS EC2 documentation (Improve network latency for Linux based instances); not \
     measured here";

/// What `busy_read` does not reach.
const EPOLL_CAVEAT: &str = "Aeron's C driver with more than 5 sockets in its sender or receiver \
     waits in epoll_wait with no timeout, which does not busy-poll: raise \
     AERON_UDP_CHANNEL_TRANSPORT_POLLER_ITERATION_THRESHOLD to the socket count";

/// Where busy polling can cost more than it saves.
const SLEEPERS_CAVEAT: &str = "Busy polling can slow a server whose many sleeping threads share \
     one CPU: likely (not proven), a thread that would sleep on its socket may first spin for up \
     to busy_read or busy_poll µs on the CPU another of them needs. Do not turn it on, or leave it \
     on, where many such threads share one CPU and their sockets take this setting: sockets on a \
     NIC (not loopback or Unix sockets) with no SO_BUSY_POLL of their own";

/// T39: a read on a kernel socket polls the NIC queue when it finds nothing
/// (`net.core.busy_read` above 0).
///
/// For sockets that set no `SO_BUSY_POLL` of their own, such as Aeron's
/// drivers': do not call it where the caller sets it. Information: every
/// socket on the host then polls, at the cost of CPU and power. Still
/// information above 0, as Aeron's C driver with many sockets waits in
/// `epoll_wait`, which does not busy-poll, and they cannot be counted from
/// here. At 0, ok on Graviton, where busy polling is not suggested. The
/// sysctls exist only in the host's network namespace, so a pod without
/// `hostNetwork` gets unknown.
///
/// Both findings warn that busy polling can slow a server whose many
/// sleeping threads share one CPU. The likely cause, not proven: a thread
/// that would sleep may first spin on the CPU another of them needs. Only
/// threads whose sockets take the setting matter: sockets on a NIC (not
/// loopback or Unix sockets) with no `SO_BUSY_POLL` of their own.
#[must_use]
pub fn t39_busy_poll(host: &Host) -> Finding {
    let id = "T39";
    let sev = Severity::Info;
    let found = |message| Finding::found(id, sev, T39_EVIDENCE, message);
    let us = match busy_poll_sysctls(host) {
        Ok(b) => b.busy_read,
        Err(e) => {
            return Finding::unknown(
                id,
                sev,
                T39_EVIDENCE,
                "cannot tell whether socket reads busy-poll".to_owned(),
                e,
            );
        }
    };
    if us > 0 {
        return found(format!(
            "net.core.busy_read is {us} µs: a socket with no SO_BUSY_POLL of its own polls the \
             NIC queue when it is read directly. {EPOLL_CAVEAT} (they cannot be counted from \
             here). {SLEEPERS_CAVEAT}"
        ));
    }
    if Platform::detect(host).is_graviton() {
        return Finding::ok(
            id,
            sev,
            T39_EVIDENCE,
            "net.core.busy_read is 0; busy polling is not suggested on Graviton (no archived run \
             supports it there)"
                .to_owned(),
        );
    }
    found(format!(
        "net.core.busy_read is 0: a socket with no SO_BUSY_POLL of its own (Aeron's drivers set \
         none) does not poll the NIC queue when a read finds nothing, so a packet waits for the \
         interrupt and its handler, on a CPU that may first have to wake (T20). Fix (node; \
         host-wide, so every socket read there polls, at more CPU and power): `sysctl -w \
         net.core.busy_read=50 net.core.busy_poll=50`, then restart the process: a socket takes \
         the value when it is made. {SLEEPERS_CAVEAT}. {EPOLL_CAVEAT}. Where your own code opens \
         the sockets, set SO_BUSY_POLL on them instead. Not measured here: compare before \
         keeping it"
    ))
}

const T31_EVIDENCE: &str = "AWS EC2 documentation (Monitor network performance for ENA settings: \
     the *_allowance_exceeded counters of `ethtool -S` count packets queued or dropped because an \
     instance allowance was exceeded); not measured here";

/// The `*_allowance_exceeded` counters of `ethtool -S` output.
fn allowances(stats: &str) -> Result<Vec<(&str, u64)>, String> {
    let mut out = Vec::new();
    for line in stats.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if !name.ends_with("_allowance_exceeded") {
            continue;
        }
        let value = value
            .trim()
            .parse()
            .map_err(|_| format!("{name} is not a number"))?;
        out.push((name, value));
    }
    if out.is_empty() {
        return Err(
            "no *_allowance_exceeded counter in the statistics (an older ENA driver)".to_owned(),
        );
    }
    Ok(out)
}

/// `interface` and the interfaces below it (`lower_*`: a bond's or VLAN's
/// NICs) that have a device, each with its driver, into `out`.
fn drivers_below(
    host: &Host,
    interface: &str,
    depth: u32,
    out: &mut Vec<(String, String)>,
) -> Result<(), ReadError> {
    if let Some(d) = interface_device(host, interface)?
        && !out.iter().any(|(n, _)| n == interface)
    {
        let driver = d.driver.unwrap_or_else(|| "none".to_owned());
        out.push((interface.to_owned(), driver));
    }
    if depth > 0 {
        for lower in lower_interfaces(host, interface)? {
            drivers_below(host, &lower, depth - 1, out)?;
        }
    }
    Ok(())
}

/// T31: ENA has not counted an exceeded instance allowance (bandwidth,
/// packet rate, connection tracking, link-local) on `interface`, or on the
/// ENA interfaces below it (a bond's or VLAN's).
///
/// `ethtool_stats` returns the output of `ethtool -S` for the interface it
/// is given; it is asked only for an interface whose driver is `ena`. A
/// device whose call fails, or whose statistics cannot be read, is skipped
/// and reported: a positive count on another device is still shown. With no
/// positive count the answer is unknown, never ok, whether one device or
/// all were skipped. The crate runs no program itself. Information, not a
/// warning: the counts are totals since the driver started them. From a pod
/// without `hostNetwork` the ENA interface is not visible: unknown.
#[must_use]
pub fn t31_ena_allowance(
    host: &Host,
    interface: &str,
    mut ethtool_stats: impl FnMut(&str) -> Result<String, String>,
) -> Finding {
    let id = "T31";
    let sev = Severity::Info;
    let cannot = || format!("cannot tell whether {interface} exceeded an ENA allowance");
    let mut drivers = Vec::new();
    if let Err(e) = drivers_below(host, interface, LOWER_DEPTH, &mut drivers) {
        return Finding::unknown(id, sev, T31_EVIDENCE, cannot(), e);
    }
    let Some((_, first)) = drivers.first() else {
        return Finding::unknown(id, sev, T31_EVIDENCE, cannot(), no_device(interface));
    };
    if !drivers.iter().any(|(_, d)| d == "ena") {
        return Finding::ok(
            id,
            sev,
            T31_EVIDENCE,
            format!("{interface}: driver {first}, not ENA: T31 is for AWS's ENA"),
        );
    }
    let (mut exceeded, mut clean, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    for (name, _) in drivers.iter().filter(|(_, d)| d == "ena") {
        let stats = match ethtool_stats(name) {
            Ok(s) => s,
            Err(e) => {
                skipped.push(format!("{name}: {e}"));
                continue;
            }
        };
        let counts = match allowances(&stats) {
            Ok(c) => c,
            Err(e) => {
                skipped.push(format!("{name}: {e}"));
                continue;
            }
        };
        let over: Vec<String> = counts
            .iter()
            .filter(|(_, v)| *v > 0)
            .map(|(n, v)| format!("{n} {v}"))
            .collect();
        if over.is_empty() {
            let names: Vec<&str> = counts.iter().map(|(n, _)| *n).collect();
            clean.push(format!("{name}: {} are 0", names.join(", ")));
        } else {
            exceeded.push(format!("{name}: {}", over.join(", ")));
        }
    }
    // A device whose statistics could not be read is reported and skipped: a
    // positive count on another device is still shown. With no positive
    // count, the skipped device could hold one, so the answer is unknown
    // (never ok), with the zero counts and the reasons.
    let note = if skipped.is_empty() {
        String::new()
    } else {
        format!(" (skipped {}, unknown for that device)", skipped.join("; "))
    };
    if exceeded.is_empty() && !skipped.is_empty() {
        let read = if clean.is_empty() {
            String::new()
        } else {
            format!("read: {}; ", clean.join("; "))
        };
        return Finding::unknown(
            id,
            sev,
            T31_EVIDENCE,
            cannot(),
            format!("{read}not read: {}", skipped.join("; ")),
        );
    }
    if exceeded.is_empty() {
        return Finding::ok(id, sev, T31_EVIDENCE, clean.join("; "));
    }
    Finding::found(
        id,
        sev,
        T31_EVIDENCE,
        format!(
            "{}{note}: the instance went over an allowance and packets were queued or \
             dropped (totals since the driver started counting). Fix: run this again under load; \
             where a count grows, send less or smaller bursts, spread the flows, or use an \
             instance size with a higher allowance",
            exceeded.join("; ")
        ),
    )
}

const T32_EVIDENCE: &str = "IPv4 and UDP headers take 28 bytes of an interface's MTU (RFC 791, \
     RFC 768); Aeron 1.54.4 aeronmd.h (AERON_MTU_LENGTH, default 1408, is the UDP payload) and \
     aeron_driver_context.c (it is held to 32..65504; 32, or no multiple of 32, is refused); AWS \
     EC2 documentation (Network MTU: 9001 within a VPC on ENA); not measured here";

/// A frame's alignment, and the data header's length: the driver takes an MTU
/// length that is a multiple of it and above it.
const FRAME_ALIGNMENT: u64 = 32;
/// The largest UDP payload the driver takes.
const MAX_UDP_PAYLOAD: u64 = 65_504;
/// The driver's `AERON_MTU_LENGTH` when unset.
const DEFAULT_MTU: u64 = 1408;

/// IPv4's header and UDP's.
const IPV4_UDP: u64 = 28;
/// The jumbo MTU ENA takes.
const ENA_JUMBO: u64 = 9001;

/// T32: Aeron's datagram fits `interface`'s MTU, and an ENA interface uses
/// jumbo frames.
///
/// `env` looks a variable up: `AERON_MTU_LENGTH`, else Aeron's default of
/// 1408, held to the range the driver holds it to. A length the driver
/// refuses to start with, and a datagram that does not fit, warn; ENA below
/// 9001 is information. Only this interface's MTU is read: the path's, a
/// channel's `mtu` and a driver properties file are not seen.
#[must_use]
pub fn t32_mtu(host: &Host, interface: &str, env: impl Fn(&str) -> Option<String>) -> Finding {
    let id = "T32";
    let sev = Severity::Warn;
    let cannot = || format!("cannot tell whether Aeron's datagrams fit {interface}'s MTU");
    let unknown = |e: &dyn std::fmt::Display| Finding::unknown(id, sev, T32_EVIDENCE, cannot(), e);
    let path = format!("/sys/class/net/{interface}/mtu");
    let mtu = match check_interface(interface)
        .and_then(|()| host.read_i64(&path))
        .and_then(|n| {
            u64::try_from(n).map_err(|_| ReadError::Malformed {
                path: path.clone(),
                detail: "a negative MTU",
            })
        }) {
        Ok(n) => n,
        Err(e) => return unknown(&e),
    };
    let set = match aeron_size(&env, "AERON_MTU_LENGTH") {
        Ok(n) => n,
        Err(e) => return unknown(&e),
    };
    let aeron = set.map_or(DEFAULT_MTU, |n| n.clamp(FRAME_ALIGNMENT, MAX_UDP_PAYLOAD));
    let fits = mtu.saturating_sub(IPV4_UDP) / FRAME_ALIGNMENT * FRAME_ALIGNMENT;
    if aeron <= FRAME_ALIGNMENT || aeron % FRAME_ALIGNMENT != 0 {
        return Finding::found(
            id,
            sev,
            T32_EVIDENCE,
            format!(
                "AERON_MTU_LENGTH is read as {aeron}: the driver refuses to start (it takes a \
                 multiple of {FRAME_ALIGNMENT} above {FRAME_ALIGNMENT}). Fix: set it to such a \
                 length, at most {fits} for {interface}'s MTU {mtu}"
            ),
        );
    }
    if aeron + IPV4_UDP > mtu {
        return Finding::found(
            id,
            sev,
            T32_EVIDENCE,
            format!(
                "AERON_MTU_LENGTH {aeron} plus {IPV4_UDP} bytes of headers is above {interface}'s \
                 MTU {mtu}: each full datagram goes as IP fragments, and losing one loses it all. \
                 Fix: set AERON_MTU_LENGTH to at most {fits} on both drivers, or raise the MTU on \
                 the whole path"
            ),
        );
    }
    let mut drivers = Vec::new();
    if let Err(e) = drivers_below(host, interface, LOWER_DEPTH, &mut drivers) {
        return unknown(&e);
    }
    if drivers.iter().any(|(_, d)| d == "ena") && mtu < ENA_JUMBO {
        return Finding::found(
            id,
            Severity::Info,
            T32_EVIDENCE,
            format!(
                "{interface}'s MTU is {mtu}; ENA takes {ENA_JUMBO} within a VPC, so each packet \
                 could carry more. Fix, where the whole path takes it: `ip link set dev \
                 {interface} mtu {ENA_JUMBO}` (node), then raise AERON_MTU_LENGTH to use it"
            ),
        );
    }
    let why = set.map_or_else(|| format!(" ({ASSUMED})"), |_| String::new());
    Finding::ok(
        id,
        sev,
        T32_EVIDENCE,
        format!(
            "AERON_MTU_LENGTH {aeron}{why} fits {interface}'s MTU {mtu} over IPv4 (IPv6 needs 20 \
             bytes more); the path's MTU, a channel's mtu and a driver properties file are not seen"
        ),
    )
}
