//! T27, ephemeral-port overlap: fixture trees that fire it (a listen port
//! range overlapping `net.ipv4.ip_local_port_range`), find it fine (no
//! overlap, or the overlap fully reserved) and cannot read it (a malformed
//! sysctl, a typed error, never a default).
#![allow(missing_docs, clippy::single_range_in_vec_init)]

mod common;

use common::Fixture;
use ergon_tune::{
    ReadError, Status, ip_local_port_range, ip_local_reserved_ports, t27_ephemeral_overlap,
};

type R = Result<(), Box<dyn std::error::Error>>;

const PORT_RANGE: &str = "/proc/sys/net/ipv4/ip_local_port_range";
const RESERVED: &str = "/proc/sys/net/ipv4/ip_local_reserved_ports";

fn host(name: &str, range: &str, reserved: &str) -> Result<Fixture, Box<dyn std::error::Error>> {
    let f = Fixture::empty(name)?;
    f.file(PORT_RANGE, &format!("{range}\n"))?;
    f.file(RESERVED, &format!("{reserved}\n"))?;
    Ok(f)
}

#[test]
fn t27_warns_when_a_listen_port_overlaps_the_ephemeral_range() -> R {
    let f = host("t27-warn", "32768 60999", "")?;
    let v = t27_ephemeral_overlap(&f.host(), &[60000..=61000]);
    assert_eq!(v.id, "T27");
    assert!(v.is_warning(), "{v}");
    for part in [
        "listen ports 60000-61000",
        "60000-60999",
        "Address already in use",
        "sysctl -w net.ipv4.ip_local_reserved_ports=",
        "32768-60999",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    assert!(v.evidence.contains("ip_local_port_range"), "{}", v.evidence);
    Ok(())
}

#[test]
fn t27_is_ok_when_there_is_no_overlap() -> R {
    let f = host("t27-no-overlap", "32768 60999", "")?;
    let v = t27_ephemeral_overlap(&f.host(), &[20000..=20099]);
    assert_eq!(v.status, Status::Ok, "{v}");
    assert!(v.message.contains("do not overlap"), "{v}");
    Ok(())
}

#[test]
fn t27_is_ok_when_the_overlap_is_fully_reserved() -> R {
    let f = host("t27-reserved", "32768 60999", "60000-60999")?;
    let v = t27_ephemeral_overlap(&f.host(), &[60000..=61000]);
    assert_eq!(v.status, Status::Ok, "{v}");
    assert!(v.message.contains("fully reserved"), "{v}");
    Ok(())
}

#[test]
fn t27_warns_naming_only_the_unreserved_part() -> R {
    let f = host("t27-partial", "32768 60999", "60000-60500")?;
    let v = t27_ephemeral_overlap(&f.host(), &[60000..=61000]);
    assert!(v.is_warning(), "{v}");
    assert!(v.message.contains("60501-60999"), "{v}");
    assert!(!v.message.contains("60000-60500"), "{v}");
    Ok(())
}

#[test]
fn a_malformed_sysctl_is_a_typed_error_never_a_default() -> R {
    let f = host("t27-bad", "garbage", "not,ports")?;
    assert!(matches!(
        ip_local_port_range(&f.host()),
        Err(ReadError::Malformed { .. })
    ));
    assert!(matches!(
        ip_local_reserved_ports(&f.host()),
        Err(ReadError::Malformed { .. })
    ));
    // A reversed range is malformed too, never silently reordered.
    let f = host("t27-reversed", "60999 32768", "10-5")?;
    assert!(matches!(
        ip_local_port_range(&f.host()),
        Err(ReadError::Malformed { .. })
    ));
    assert!(matches!(
        ip_local_reserved_ports(&f.host()),
        Err(ReadError::Malformed { .. })
    ));
    // The check reports unknown (with the reason), never a guessed range.
    let v = t27_ephemeral_overlap(&f.host(), &[60000..=61000]);
    assert!(v.is_unknown(), "{v}");
    Ok(())
}

#[test]
fn a_reversed_listen_range_is_unknown_never_ok() -> R {
    let f = host("t27-reversed-listen", "32768 60999", "")?;
    let v = t27_ephemeral_overlap(&f.host(), &[std::ops::RangeInclusive::new(61000, 60000)]);
    assert!(v.is_unknown(), "{v}");
    Ok(())
}

#[test]
fn t27_warns_naming_only_the_overlapping_ranges() -> R {
    let f = host("t27-two-listen", "32768 60999", "")?;
    let v = t27_ephemeral_overlap(&f.host(), &[20000..=20099, 60000..=61000]);
    assert!(v.is_warning(), "{v}");
    assert!(v.message.contains("60000-61000"), "{v}");
    assert!(!v.message.contains("20000-20099"), "{v}");
    Ok(())
}

#[test]
fn reserved_list_parses_sorts_and_merges_multiple_entries() -> R {
    let f = host("t27-multi-reserved", "32768 60999", "8000-8010,9000")?;
    let expected: Vec<std::ops::RangeInclusive<u16>> = vec![8000..=8010, 9000..=9000];
    assert_eq!(ip_local_reserved_ports(&f.host())?, expected);
    let f = host("t27-multi-sorted", "32768 60999", "9000,8000-8010")?;
    let expected: Vec<std::ops::RangeInclusive<u16>> = vec![8000..=8010, 9000..=9000];
    assert_eq!(ip_local_reserved_ports(&f.host())?, expected);
    let f = host("t27-multi-merged", "32768 60999", "8000-8010,8011-8020")?;
    let expected: Vec<std::ops::RangeInclusive<u16>> = vec![8000..=8020];
    assert_eq!(ip_local_reserved_ports(&f.host())?, expected);
    Ok(())
}

#[test]
fn an_empty_reserved_entry_is_malformed_but_no_ports_is_ok() -> R {
    let f = host("t27-empty-entry", "32768 60999", "8000,,9000")?;
    assert!(matches!(
        ip_local_reserved_ports(&f.host()),
        Err(ReadError::Malformed { .. })
    ));
    let f = host("t27-no-reserved", "32768 60999", "")?;
    assert_eq!(ip_local_reserved_ports(&f.host())?, Vec::new());
    Ok(())
}

#[test]
fn the_reserved_ports_fix_joins_ranges_without_spaces() -> R {
    let f = host("t27-join", "32768 60999", "")?;
    let v = t27_ephemeral_overlap(&f.host(), &[40000..=40099, 50000..=50099]);
    assert!(v.is_warning(), "{v}");
    assert!(v.message.contains("40000-40099,50000-50099"), "{v}");
    Ok(())
}
