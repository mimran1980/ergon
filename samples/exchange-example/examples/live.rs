//! `just run-sample`: an embedded media driver in the directory given, SBE
//! `AppMessage`s published and consumed until SIGINT, SIGTERM or SIGHUP:
//!
//! | stream | channel | publishers | consumers | payload |
//! |---|---|---|---|---|
//! | 1001 | IPC | 2 | 2 | `Trade` |
//! | 1002 | IPC | 1 | 1 | `L2Book` |
//! | 1003 | UDP loopback | 1 | 1 | `L2Book` |
//!
//! Each publisher sends 10 per second. Exits non-zero unless every consumer
//! decoded everything published on its stream.
//!
//! Built with `--features archive` (`just run-sample archive`), it also waits
//! for an Aeron Archive on the same driver (IPC control channels) and has it
//! record all three streams before publishing.

use std::error::Error;
use std::ffi::CStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use exchange_example::config::{CHANNEL, SYMBOL};
use exchange_example::market::{Level, NormalizedEventRef, WireDec};
use exchange_example::normalized_app::{AnyMessage, AppMessageDecoder};
use exchange_example::publication::{AeronPublication, ClaimPublisher, derive_ipc_mtu};
use rusteron_client::cformat;

const PERIOD: Duration = Duration::from_millis(100);
#[derive(Default)]
struct Received {
    trades: u64,
    books: u64,
    errors: u64,
}

impl Received {
    fn on_message(&mut self, buf: &[u8]) {
        match decode(buf) {
            Some(true) => self.trades += 1,
            Some(false) => self.books += 1,
            None => self.errors += 1,
        }
    }

    const fn total(&self) -> u64 {
        self.trades + self.books
    }
}

/// `Some(true)` for a trade, `Some(false)` for a book.
fn decode(buf: &[u8]) -> Option<bool> {
    let outer = AppMessageDecoder::try_decode(buf, 0).ok()?;
    let (_, after_name) = outer.into_app_name().ok()?;
    let (frame, _) = after_name.into_payload_as_message().ok()?;
    match frame.message {
        AnyMessage::Trade(_) => Some(true),
        AnyMessage::L2Book(_) => Some(false),
        _ => None,
    }
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let dir = std::env::args().nth(1).ok_or("usage: live <aeron-dir>")?;
    let running = Arc::new(AtomicBool::new(true));
    let stop = running.clone();
    ctrlc::set_handler(move || stop.store(false, Ordering::SeqCst))?;

    let mtu = derive_ipc_mtu();
    let driver_dir = cformat!("{dir}");
    let driver = rusteron_media_driver::testing::EmbeddedDriver::launch_with(|ctx| {
        ctx.set_dir(&driver_dir)?;
        // Refuse a directory another live driver owns instead of deleting it.
        ctx.set_dir_delete_on_start(false)?;
        ctx.set_ipc_mtu_length(mtu).map(drop)
    })?;
    // One client per publisher and consumer, each named, as separate processes
    // would be. Declared after the driver, so they close before it.
    let mut clients = Vec::new();
    let mut client = |name: &CStr| -> Result<rusteron_client::Aeron, rusteron_client::AeronCError> {
        let ctx = rusteron_client::AeronContext::new()?;
        ctx.set_dir(&driver_dir)?;
        ctx.set_client_name(name)?;
        let aeron = rusteron_client::Aeron::new(&ctx)?;
        aeron.start()?;
        clients.push((aeron.clone(), ctx));
        Ok(aeron)
    };
    // A free port, so a second sample (another checkout) does not collide.
    let port =
        rusteron_media_driver::testing::find_unused_udp_port(40456).ok_or("no free UDP port")?;
    let udp = cformat!("aeron:udp?endpoint=127.0.0.1:{port}");
    // One entry per publisher: client name, channel, stream, whether it sends books.
    let publisher_specs: [(&CStr, &CStr, i32, bool); 4] = [
        (c"trade-publisher-a", CHANNEL, 1001, false),
        (c"trade-publisher-b", CHANNEL, 1001, false),
        (c"book-publisher", CHANNEL, 1002, true),
        (c"udp-book-publisher", &udp, 1003, true),
    ];
    // One entry per consumer: client name, channel, stream.
    let consumer_specs: [(&CStr, &CStr, i32); 4] = [
        (c"trade-consumer-a", CHANNEL, 1001),
        (c"trade-consumer-b", CHANNEL, 1001),
        (c"book-consumer", CHANNEL, 1002),
        (c"udp-book-consumer", &udp, 1003),
    ];
    // Consumers first, so every publication has them from its first message.
    let mut consumers = Vec::new();
    for (name, channel, stream) in consumer_specs {
        let subscription = client(name)?
            .async_add_subscription::<
                rusteron_client::AeronAvailableImageLogger,
                rusteron_client::AeronUnavailableImageLogger,
            >(channel, stream, None, None)?
            .poll_blocking(Duration::from_secs(5))?;
        let assembler = rusteron_client::AeronFragmentClosureAssembler::new()?;
        consumers.push((stream, subscription, assembler, Received::default()));
    }
    let mut publishers = Vec::new();
    #[cfg(feature = "archive")]
    let mut sessions = Vec::new();
    for (name, channel, stream, books) in publisher_specs {
        let publication = client(name)?
            .async_add_exclusive_publication(channel, stream)?
            .poll_blocking(Duration::from_secs(5))?;
        #[cfg(feature = "archive")]
        sessions.push(publication.get_constants()?.session_id());
        let publisher = ClaimPublisher::new(AeronPublication(publication));
        publishers.push((stream, books, publisher));
    }
    println!("driver {}", driver.dir());
    // Held to the end: the archive client records while it is open.
    #[cfg(feature = "archive")]
    let recording = record(
        &driver_dir,
        &[(CHANNEL, 1001), (CHANNEL, 1002), (&udp, 1003)],
        &running,
    )?;
    // Whether the archive has written data from every publisher.
    #[cfg(feature = "archive")]
    let recorded = || {
        use rusteron_archive::RecordingPos;
        let counters = recording.1.counters_reader();
        sessions.iter().all(|&session| {
            let id = RecordingPos::find_counter_id_by_session(&counters, session);
            id >= 0 && counters.get_counter_value(id).is_ok_and(|p| p > 0)
        })
    };
    #[cfg(not(feature = "archive"))]
    let recorded = || true;

    let mut sequence = 0_u64;
    let mut next = Instant::now();
    let mut drain_until = None;
    let mut ready = false;
    loop {
        let stopping = !running.load(Ordering::SeqCst);
        if !stopping && Instant::now() >= next {
            next += PERIOD;
            sequence += 1;
            for (_, books, publisher) in &mut publishers {
                publish(publisher, sequence, *books)?;
            }
        }
        for (_, subscription, assembler, received) in &mut consumers {
            assembler.poll(subscription, |buf, _| received.on_message(buf), 16)?;
        }
        if !ready && consumers.iter().all(|c| c.3.total() >= 20) && recorded() {
            ready = true;
            println!("ready: every consumer has 20 messages");
        }
        if stopping {
            let deadline =
                *drain_until.get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
            let drained = consumers
                .iter()
                .all(|c| c.3.total() >= published(&publishers, c.0));
            if drained || Instant::now() >= deadline {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    let mut complete = true;
    for (index, (stream, _, _, received)) in consumers.iter().enumerate() {
        let sent = published(&publishers, *stream);
        println!(
            "consumer {index} stream {stream}: published={sent} received={} trades={} books={} decode_errors={}",
            received.total(),
            received.trades,
            received.books,
            received.errors
        );
        complete &= sent > 0 && received.total() == sent && received.errors == 0;
    }
    if !complete {
        return Err("a consumer did not decode every published message".into());
    }
    Ok(())
}

/// Connect to the archive on the driver in `dir`, waiting for it to start, and
/// record each `(channel, stream)` as the local publications send it. Fails as
/// soon as `running` is cleared, so a signal still drops the driver.
#[cfg(feature = "archive")]
fn record(
    dir: &CStr,
    streams: &[(&CStr, i32)],
    running: &AtomicBool,
) -> Result<
    (
        rusteron_archive::AeronArchive,
        rusteron_archive::Aeron,
        rusteron_archive::AeronContext,
    ),
    Box<dyn Error + Send + Sync>,
> {
    use rusteron_archive::{
        Aeron, AeronArchiveAsyncConnect, AeronArchiveContext, AeronContext, SOURCE_LOCATION_LOCAL,
    };

    let context = AeronContext::new()?;
    context.set_dir(dir)?;
    context.set_client_name(c"recorder")?;
    let aeron = Aeron::new(&context)?;
    aeron.start()?;
    let archive_context = AeronArchiveContext::new()?;
    archive_context.set_aeron(&aeron)?;
    archive_context.set_control_request_channel(CHANNEL)?;
    archive_context.set_control_response_channel(CHANNEL)?;
    // The JVM may still be starting; Aeron's default gives it only 10 s.
    archive_context.set_message_timeout_ns(30_000_000_000)?;
    let stopped = || {
        if running.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err("stopped while starting to record")
        }
    };
    // Not `poll_blocking`, which cannot be stopped. `poll` fails at the
    // message timeout.
    let connecting = AeronArchiveAsyncConnect::new_with_aeron(&archive_context, &aeron)?;
    let archive = loop {
        stopped()?;
        if let Some(archive) = connecting.poll()? {
            break archive;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    for &(channel, stream) in streams {
        // shortcut: a call already waiting on a dead archive still takes the
        // message timeout; use the async recording requests if that matters.
        stopped()?;
        archive.start_recording(channel, stream, SOURCE_LOCATION_LOCAL, false)?;
        println!("recording stream {stream}");
    }
    Ok((archive, aeron, context))
}

type Publisher = (i32, bool, ClaimPublisher<AeronPublication>);

/// Messages committed on `stream`, by all its publishers.
fn published(publishers: &[Publisher], stream: i32) -> u64 {
    publishers
        .iter()
        .filter(|p| p.0 == stream)
        .map(|p| p.2.counters().published)
        .sum()
}

/// One made-up `L2Book` or `Trade`.
fn publish(
    publisher: &mut ClaimPublisher<AeronPublication>,
    sequence: u64,
    book: bool,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos())?;
    let mid = 5_000_000 + i64::try_from(sequence * 37 % 101)?;
    let level = |price, size| Level {
        price: WireDec::new(price, -2),
        size: WireDec::new(size, -3),
    };
    let bids = [level(mid - 1, 250), level(mid - 2, 1_500)];
    let asks = [level(mid + 1, 100), level(mid + 2, 900)];
    publisher.publish(&if !book {
        NormalizedEventRef::Trade {
            symbol: SYMBOL,
            exchange_ts_ns: now,
            receive_ts_ns: now,
            sequence,
            price: WireDec::new(mid, -2),
            size: WireDec::new(i64::try_from(1 + sequence % 9)?, -3),
            is_buy: sequence.is_multiple_of(2),
        }
    } else {
        NormalizedEventRef::L2Book {
            symbol: SYMBOL,
            exchange_ts_ns: now,
            receive_ts_ns: now,
            sequence,
            bids: &bids,
            asks: &asks,
        }
    });
    Ok(())
}
