//! The tool reads `cnc.dat` and the loss report by offset; Aeron's own C
//! reader maps them. On a live driver both must say the same.

mod common;

use std::ffi::CString;
use std::time::Duration;

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::{now_ms, read};
use rusteron_client::AeronCnc;

#[test]
fn the_offset_reader_agrees_with_aerons_mapped_reader_on_a_live_driver() -> TestResult {
    let fx = Fixture::start("cnc-parity")?;
    let (_ctx, aeron) = fx.client()?;
    let sub = aeron.add_subscription(
        c"aeron:ipc?term-length=64k",
        4101,
        rusteron_client::Handlers::NONE,
        rusteron_client::Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let publication =
        aeron.add_publication(c"aeron:ipc?term-length=64k", 4101, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;

    let ours = read(&fx.dir, now_ms())?;
    let cnc = AeronCnc::open(&CString::new(fx.dir.as_os_str().as_encoded_bytes())?)?;

    assert_eq!(ours.driver.pid, cnc.pid()?);
    assert_eq!(ours.driver.start_ms, cnc.start_timestamp()?);
    assert_eq!(ours.driver.cnc_version, cnc.cnc_version()?);
    assert_eq!(
        ours.driver.client_liveness_timeout_ns,
        cnc.client_liveness_timeout()?
    );
    assert_eq!(ours.driver.to_driver_buffer, cnc.to_driver_buffer_length()?);
    assert_eq!(ours.driver.error_log_buffer, cnc.error_log_buffer_length()?);
    // The driver beats every ten ms or so: the two reads are close.
    assert!((cnc.to_driver_heartbeat() - ours.driver.heartbeat_ms).abs() < 2_000);

    let mut theirs = Vec::new();
    let reader = cnc.counters_reader();
    reader.foreach_counter_fn(|_value, id, type_id, key: &[u8], label: &str| {
        theirs.push((
            id,
            type_id,
            key.to_vec(),
            label.to_owned(),
            reader.counter_registration_id(id).unwrap_or(0),
            reader.counter_owner_id(id).unwrap_or(-1),
        ));
    });
    let mine: Vec<_> = ours
        .counters
        .iter()
        .map(|c| {
            let d = &ours.details[&c.id];
            (
                c.id,
                c.type_id,
                d.key.clone(),
                c.label.clone(),
                d.registration_id,
                d.owner_id,
            )
        })
        .collect();
    assert_eq!(mine, theirs);
    assert!(mine.len() > 30, "only {} counters", mine.len());

    let mut errors = Vec::new();
    cnc.error_log_read_fn(
        |count: i32, first: i64, last: i64, message: &str| {
            errors.push((count, first, last, message.to_owned()));
        },
        0,
    );
    let ours_errors: Vec<_> = ours
        .errors
        .iter()
        .map(|e| (e.count, e.first_ms, e.last_ms, e.message.clone()))
        .collect();
    assert_eq!(ours_errors, errors);
    assert_eq!(ours.notes, Vec::<String>::new());
    drop((sub, publication));
    Ok(())
}

/// A loss report entry for session 7 and stream 9 as the driver lays it out.
fn loss_entry(channel: &[u8], source: &[u8]) -> Result<Vec<u8>, std::num::TryFromIntError> {
    let mut e = Vec::new();
    for v in [5_i64, 640, 10, 20] {
        e.extend_from_slice(&v.to_le_bytes());
    }
    e.extend_from_slice(&7_i32.to_le_bytes());
    e.extend_from_slice(&9_i32.to_le_bytes());
    e.extend_from_slice(&i32::try_from(channel.len())?.to_le_bytes());
    e.extend_from_slice(channel);
    while e.len() % 4 != 0 {
        e.push(0);
    }
    e.extend_from_slice(&i32::try_from(source.len())?.to_le_bytes());
    e.extend_from_slice(source);
    Ok(e)
}

/// An error entry and a loss entry written by hand read the same by both
/// readers, so the layouts here are Aeron's.
#[test]
fn an_error_entry_and_a_loss_entry_read_as_aeron_reads_them() -> TestResult {
    use std::os::unix::fs::FileExt as _;
    let fx = Fixture::start("cnc-entries")?;
    let dir = fx.frozen("cnc-entries-copy")?;
    let cnc_path = dir.join("cnc.dat");
    let mut bytes = std::fs::read(&cnc_path)?;
    let len = |i: usize| -> usize {
        i32::from_le_bytes([
            bytes[4 * i],
            bytes[4 * i + 1],
            bytes[4 * i + 2],
            bytes[4 * i + 3],
        ])
        .try_into()
        .unwrap_or(0)
    };
    let log_at = 128 + len(1) + len(2) + len(3) + len(4);
    let text = b"java.lang.IllegalStateException: boom";
    let entry = 24 + text.len();
    bytes[log_at + 4..log_at + 8].copy_from_slice(&3_i32.to_le_bytes());
    bytes[log_at + 8..log_at + 16].copy_from_slice(&2_000_i64.to_le_bytes());
    bytes[log_at + 16..log_at + 24].copy_from_slice(&1_000_i64.to_le_bytes());
    bytes[log_at + 24..log_at + entry].copy_from_slice(text);
    bytes[log_at..log_at + 4].copy_from_slice(&i32::try_from(entry)?.to_le_bytes());
    std::fs::write(&cnc_path, &bytes)?;

    let loss = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join("loss-report.dat"))?;
    let e = loss_entry(b"aeron:udp?endpoint=h:1", b"10.0.0.1:2")?;
    // The count is written last, as the driver does: it makes the entry real.
    loss.write_all_at(&e[8..], 8)?;
    loss.write_all_at(&e[..8], 0)?;

    let ours = read(&dir, now_ms())?;
    let cnc = AeronCnc::open(&CString::new(dir.as_os_str().as_encoded_bytes())?)?;
    let mut errors = Vec::new();
    cnc.error_log_read_fn(
        |count: i32, first: i64, last: i64, message: &str| {
            errors.push((count, first, last, message.to_owned()));
        },
        0,
    );
    let mut losses = Vec::new();
    cnc.loss_reporter_read_fn(
        |count: i64,
         bytes: i64,
         first: i64,
         last: i64,
         session: i32,
         stream: i32,
         channel: &str,
         source: &str| {
            losses.push((
                count,
                bytes,
                first,
                last,
                session,
                stream,
                channel.to_owned(),
                source.to_owned(),
            ));
        },
    )?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(losses.len(), 1, "{losses:?}");
    let ours_errors: Vec<_> = ours
        .errors
        .iter()
        .map(|e| (e.count, e.first_ms, e.last_ms, e.message.clone()))
        .collect();
    let ours_losses: Vec<_> = ours
        .losses
        .iter()
        .map(|l| {
            (
                l.count,
                l.bytes,
                l.first_ms,
                l.last_ms,
                l.session_id,
                l.stream_id,
                l.channel.clone(),
                l.source.clone(),
            )
        })
        .collect();
    assert_eq!(ours_errors, errors);
    assert_eq!(ours_losses, losses);
    assert_eq!(ours.notes, Vec::<String>::new());
    Ok(())
}
