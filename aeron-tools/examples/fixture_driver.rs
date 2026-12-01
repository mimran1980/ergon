//! A media driver to point `ergo-aeron` at: an embedded C driver in the
//! directory given (default `target/fixture-aeron`), with one IPC stream
//! (stream 1001) whose only subscriber never polls, so its publisher is held
//! at the limit; a live IPC stream (stream 1002) carrying a car-schema
//! message every 20 ms, its serial number counting up, to a subscriber that
//! keeps up; and one refused UDP endpoint in the error log. Runs until
//! Ctrl-C.
//!
//! ```sh
//! cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron
//! cargo run -p ergo-aeron-tools --bin ergo-aeron -- streams --aeron-dir target/fixture-aeron --format table
//! cargo run -p ergo-aeron-tools --bin ergo-aeron -- messages --aeron-dir target/fixture-aeron \
//!     --stream 1002 --schema sbe/tests/fixtures/schemas/car.xml --format compact --follow
//! ```

use std::ffi::CString;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rusteron_client::{Aeron, AeronContext, Handlers};
use rusteron_media_driver::{AeronDriver, AeronDriverContext};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/fixture-aeron".to_owned());
    let cdir = CString::new(dir.clone())?;
    let driver = AeronDriverContext::new()?;
    driver.set_dir(&cdir)?;
    driver.set_dir_delete_on_start(true)?;
    driver.set_dir_delete_on_shutdown(true)?;
    driver.set_term_buffer_sparse_file(true)?;
    driver.set_ipc_term_buffer_length(64 * 1024)?;
    let (stop, handle) = AeronDriver::launch_embedded(driver, true);

    let ctx = AeronContext::new()?;
    ctx.set_dir(&cdir)?;
    let aeron = Aeron::new(&ctx)?;
    aeron.start()?;
    let uri = c"aeron:ipc?term-length=65536";
    let _subscriber = aeron.add_subscription(
        uri,
        1001,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let publication = aeron.add_publication(uri, 1001, Duration::from_secs(5))?;
    // The driver logs why it cannot resolve this endpoint (the Errors tab).
    let refused = aeron.add_publication(
        c"aeron:udp?endpoint=no-such-host.invalid:40123",
        5,
        Duration::from_secs(5),
    );
    let live_uri = c"aeron:ipc?term-length=65536";
    let reader = aeron.add_subscription(
        live_uri,
        1002,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let live = aeron.add_publication(live_uri, 1002, Duration::from_secs(5))?;
    // A car message (header, then the uint32 serialNumber at byte 8).
    let mut car = include_bytes!("../../sbe/inspect/tests/book/car.bin").to_vec();
    println!(
        "driver in {dir}: stream 1001 held by a subscriber that never polls; stream 1002 live with car messages; refused endpoint: {}; Ctrl-C stops it",
        refused.is_err()
    );
    let msg = [7u8; 1000];
    let mut serial: u32 = 0;
    while !stop.load(Ordering::Acquire) {
        // Keeps offering; once the window is full every offer is refused.
        let _ = publication.offer_raw(&msg, Handlers::NONE);
        car[8..12].copy_from_slice(&serial.to_le_bytes());
        if live.offer_raw(&car, Handlers::NONE) > 0 {
            serial += 1;
        }
        reader.poll_fn(|_, _| {}, 100)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(live);
    drop(reader);
    drop(publication);
    drop(aeron);
    handle
        .join()
        .map_err(|_| "the driver thread panicked")?
        .map_err(|e| e.to_string())?;
    Ok(())
}
