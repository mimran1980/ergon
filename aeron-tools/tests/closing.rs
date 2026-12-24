//! A client that is detached while its reader is still connecting: the reader
//! makes no session after the stop, and the screen never waits for it.

#![cfg(feature = "archive")]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::archive::{ArchiveFeed, Control, Online, hold_readers_for};

fn ipc() -> Control {
    Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    }
}

#[test]
fn a_connect_told_to_stop_makes_no_client() -> TestResult {
    // Set before the connect starts: it looks first, so no client is made on
    // the directory (which holds no driver to make one on).
    let stop = AtomicBool::new(true);
    let dir = std::env::temp_dir().join(format!("ergo-closing-{}", std::process::id()));
    let began = Instant::now();
    let why = Online::connect_until(&dir, &ipc(), Duration::from_secs(10), &stop)
        .err()
        .ok_or("connected")?
        .to_string();
    assert!(why.contains("closed before it connected"), "{why}");
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "{:?}",
        began.elapsed()
    );
    Ok(())
}

#[test]
fn a_stop_set_while_the_session_is_connecting_ends_the_connect_with_no_session() -> TestResult {
    // A driver with no archive behind it: the client is made and the session
    // request goes out, but nothing ever answers, so the connect would poll
    // for the whole 10 s.
    let f = Fixture::start("closing-mid-connect")?;
    let stop = AtomicBool::new(false);
    // Timed inside the scope: leaving it waits for the stopping thread, so a
    // time taken after it could never be under the 500 ms.
    let (result, took) = std::thread::scope(|s| {
        let began = Instant::now();
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            stop.store(true, Ordering::Relaxed);
        });
        let result = Online::connect_until(&f.dir, &ipc(), Duration::from_secs(10), &stop);
        (result, began.elapsed())
    });
    let why = result.err().ok_or("connected")?.to_string();
    assert!(why.contains("closed before it connected"), "{why}");
    // Not before the stop (the connect was under way, not refused at once),
    // and long before its own 10 s.
    assert!(took >= Duration::from_millis(450), "{took:?}: {why}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    Ok(())
}

#[test]
fn closing_a_feed_does_not_wait_for_a_reader_that_is_slow_to_end() -> TestResult {
    let dir = std::env::temp_dir().join(format!("ergo-closing-feed-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    // The reader takes 600 ms to end, as one still connecting does.
    hold_readers_for(600);
    // A channel the reader refuses at once, so it makes no client and ends as
    // soon as it is told to, but for the held 600 ms.
    let refused = Control {
        channel: "refused".into(),
        ..ipc()
    };
    let feed = ArchiveFeed::start(&dir, Some(refused), None, Duration::from_millis(50));
    let began = Instant::now();
    let mut closing = feed.close();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(300), "waited {took:?}");
    // Not gone yet: the front end keeps saying CLIENT until it is.
    assert!(!closing.done());
    let until = Instant::now() + Duration::from_secs(30);
    while !closing.done() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    hold_readers_for(0);
    assert!(closing.done(), "the reader never ended");
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// What a connect to `dir` ended with (the error text, or `connected`) and
/// when it ended, run on a thread of its own so the test can stop the driver
/// while it waits. The time is taken against the moment the test injects the
/// change, not the start of the connect, which includes the client's start-up.
fn connect_in_background(dir: std::path::PathBuf) -> std::thread::JoinHandle<(String, Instant)> {
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let why = Online::connect_until(&dir, &ipc(), Duration::from_secs(10), &stop)
            .err()
            .map_or_else(|| "connected".to_owned(), |e| e.to_string());
        (why, Instant::now())
    })
}

/// A connect on a driver that has stopped ends long before its own 10 s.
fn assert_ended_early(why: &str, took: Duration) {
    assert!(
        why.contains("closed or is not responding"),
        "{why} (after {took:?})"
    );
    assert!(took < Duration::from_secs(5), "{took:?}: {why}");
}

/// `cnc.dat` is gone while the driver runs on (so its mapped heartbeat stays
/// fresh and nothing else is disturbed): only the look for a missing file can
/// end the wait, and the client would hold the unlinked files for the whole
/// connect time.
#[test]
fn a_cnc_file_that_is_gone_ends_a_connect_at_once() -> TestResult {
    let f = Fixture::start("closing-gone")?;
    let counters = f.wait_for(|_| true)?.counters.len();
    let connect = connect_in_background(f.dir.clone());
    wait_attached(&f, counters)?;
    let injected = Instant::now();
    std::fs::remove_file(f.dir.join("cnc.dat"))?;
    let (why, ended) = connect.join().map_err(|_| "the connect panicked")?;
    drop(f);
    assert_ended_early(&why, ended.saturating_duration_since(injected));
    Ok(())
}

/// End to end: the fixture driver deletes its directory when it closes, as
/// the tool's own embedded driver does. `cnc.dat` is gone within microseconds
/// of the cleared heartbeat, so the connect never sees a negative heartbeat.
/// The connect ends at once either by the look finding `cnc.dat` gone (the
/// test above isolates that) or by the client's own failure, whichever is
/// first. A driver that closes and keeps its directory has no test here for
/// the same reason: the client's own failure comes in the same 100 ms, so
/// only the unit tests of the cleared heartbeat can isolate that look.
#[test]
fn a_driver_that_closes_and_deletes_its_directory_ends_a_connect_at_once() -> TestResult {
    let f = Fixture::start("closing-deleted")?;
    let counters = f.wait_for(|_| true)?.counters.len();
    let connect = connect_in_background(f.dir.clone());
    wait_attached(&f, counters)?;
    let injected = Instant::now();
    drop(f);
    let (why, ended) = connect.join().map_err(|_| "the connect panicked")?;
    let took = ended.saturating_duration_since(injected);
    // Either the look found `cnc.dat` gone, or the client, still mapping the
    // publication, failed on the files that went with the directory (in more
    // than one wording). Both end the connect at once with no client kept:
    // what must not happen is the connect waiting out its 10 s.
    assert!(took < Duration::from_secs(5), "{took:?}: {why}");
    assert!(!why.contains("timed out"), "{took:?}: {why}");
    Ok(())
}

/// Another driver answers in the directory before the connect looks again:
/// its heartbeat is fresh and `cnc.dat` is never missing (a copy of the other
/// driver's is renamed over it in one step, and the first driver keeps
/// running), so only the check that the client's driver is the one in the
/// directory can end the wait.
#[test]
fn a_driver_replaced_in_the_directory_ends_a_connect_at_once() -> TestResult {
    let f = Fixture::start("closing-replaced")?;
    let other = Fixture::start("closing-replacement")?;
    let (first, second) = (f.wait_for(|_| true)?, other.wait_for(|_| true)?);
    assert_ne!(
        first.driver.start_ms, second.driver.start_ms,
        "the two drivers cannot be told apart"
    );
    let counters = first.counters.len();
    let connect = connect_in_background(f.dir.clone());
    wait_attached(&f, counters)?;
    let swap = f.dir.join("cnc.dat.swap");
    std::fs::copy(other.dir.join("cnc.dat"), &swap)?;
    // After the 11 MiB copy: only the swap is what the connect must see.
    let injected = Instant::now();
    std::fs::rename(&swap, f.dir.join("cnc.dat"))?;
    let (why, ended) = connect.join().map_err(|_| "the connect panicked")?;
    drop((f, other));
    assert_ended_early(&why, ended.saturating_duration_since(injected));
    Ok(())
}

/// Wait until the connect on `f` is under way: the driver has more counters
/// than `counters`, its count before the connect began, and one of them is
/// the position counter of the session request's publication (stream 10),
/// which only the connect's client can have added. The client may still be
/// mapping that publication (no archive answers, so nothing is offered and
/// the position stays 0: there is nothing more to see from the driver), so a
/// test that deletes the driver's files must accept the client's own failure
/// to map them as an early end too.
/// (The connect reads its header before that, so what the test does next is
/// always seen by its looks.)
fn wait_attached(f: &Fixture, counters: usize) -> TestResult {
    f.wait_for(|s| {
        s.counters.len() > counters
            && s.counters.iter().any(|c| {
                c.label.starts_with("pub-pos")
                    && c.stream
                        .as_ref()
                        .is_some_and(|k| k.stream_id == ipc().stream_id)
            })
    })?;
    Ok(())
}

/// A frozen `cnc.dat` copy in a directory of its own, named by pid and a
/// nanosecond stamp so a left-over read-only copy never blocks another run.
/// The value owns its directory before the copy is made, so a copy that fails
/// part way leaves nothing. [`FrozenCnc::remove`] restores write permission
/// and removes the directory, reporting a failure; dropping does the same on
/// an unwind, best effort.
struct FrozenCnc {
    dir: std::path::PathBuf,
}

impl FrozenCnc {
    fn of(f: &Fixture, name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let name = format!("{name}-{}-{stamp}", std::process::id());
        let owned = Self {
            dir: Fixture::frozen_path(&name),
        };
        f.frozen(&name)?;
        Ok(owned)
    }

    fn remove(&self) -> Result<(), Box<dyn std::error::Error>> {
        match std::fs::set_permissions(
            self.dir.join("cnc.dat"),
            std::fs::Permissions::from_mode(0o644),
        ) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

impl Drop for FrozenCnc {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// A header that is not beaten any more (a driver killed, a frozen file) is a
/// stopped driver once its heartbeat is older than its liveness timeout: no
/// client is made. The frozen `cnc.dat` is read-only, and a client maps it
/// read-write, so a client that was made would fail on the permission instead
/// of with the stopped-driver text: only the look before the client is made
/// can give that text. (A mode check, asserted below, so a run as root or on
/// a filesystem that ignores modes fails loudly.)
#[test]
fn a_stale_heartbeat_before_the_connect_makes_no_client() -> TestResult {
    let f = Fixture::start_with("closing-stale-pre", |ctx| {
        // The driver refuses a timeout that is not above its timer interval (1 s).
        ctx.set_client_liveness_timeout_ns(2_000_000_000)?;
        Ok(())
    })?;
    let frozen = FrozenCnc::of(&f, "closing-stale-frozen")?;
    let cnc = frozen.dir.join("cnc.dat");
    std::fs::set_permissions(&cnc, std::fs::Permissions::from_mode(0o444))?;
    // The mode must bite here: running as root, or on a filesystem that
    // ignores modes, would let a client map the copy read-write and make this
    // test pass for the wrong reason.
    // Opened as the client opens it (read and write), and the refusal must be
    // the permission, not some other error.
    let probe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&cnc);
    assert!(
        matches!(&probe, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
        "the read-only cnc.dat is not refused with PermissionDenied for read and write ({probe:?}): running as root or on a filesystem that ignores modes, so this test cannot say what it claims"
    );
    std::thread::sleep(Duration::from_millis(2_500));
    let began = Instant::now();
    let stop = AtomicBool::new(false);
    let result = Online::connect_until(&frozen.dir, &ipc(), Duration::from_secs(10), &stop);
    let took = began.elapsed();
    // The copy is removed before anything is asserted, and a removal that
    // fails fails the test; the guard still cleans up if anything above panics.
    frozen.remove()?;
    let why = result.err().ok_or("connected")?.to_string();
    assert_ended_early(&why, took);
    // No client is made: far below the 10 s a connect would wait, with room
    // for a loaded machine's scheduling pauses.
    assert!(took < Duration::from_secs(2), "{took:?}");
    Ok(())
}
