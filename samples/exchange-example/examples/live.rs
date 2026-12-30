//! `just run-sample`: an embedded media driver in the directory given, SBE
//! messages published and consumed until SIGINT, SIGTERM or SIGHUP:
//!
//! | stream | channel `alias` | publishers | consumers | payload |
//! |---|---|---|---|---|
//! | 1001 | `trades` (IPC) | 2 | 2 | `Trade` in an `AppMessage` |
//! | 1002 | `btc-book` (IPC) | 1 | 1 | `L2Book`, `BTCUSDT`, 2 levels a side |
//! | 1003 | `eth-book` (UDP loopback) | 1 | 1 | `L2Book`, `ETHUSDT`, 5 levels a side |
//! | 1004 | `cars` (IPC) | 1 | 1 | `Car`, of another schema |
//!
//! Each publisher sends 10 per second. Exits non-zero unless every consumer
//! decoded everything published on its stream.
//!
//! Built with `--features archive` (`just run-sample archive`), it also waits
//! for an Aeron Archive on the same driver and has it record every stream
//! before publishing. The archive's own streams are then busy too: control
//! requests on 10 (`archive-request`), responses on 20 (`archive-response`)
//! and recording events on 30 (`recording-events`).

use std::error::Error;
use std::ffi::CStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ergo_aeron::{BackoffIdleStrategy, IdleStrategy, cformat};
use exchange_example::config::SYMBOL;
use exchange_example::market::{Level, NormalizedEventRef, WireDec};
use exchange_example::normalized_app::{AnyMessage, AppMessageDecoder};
use exchange_example::publication::{AeronPublication, ClaimPublisher, derive_ipc_mtu};

const PERIOD: Duration = Duration::from_millis(100);
const TRADES: &CStr = c"aeron:ipc?alias=trades";
const BTC_BOOK: &CStr = c"aeron:ipc?alias=btc-book";
const CARS: &CStr = c"aeron:ipc?alias=cars";
/// One `Car`, as the inspector's own example encodes it.
const CAR: &[u8] = include_bytes!("../../../sbe/inspect/tests/book/car.bin");

#[derive(Default)]
struct Received {
    trades: u64,
    books: u64,
    cars: u64,
    errors: u64,
}

impl Received {
    fn on_message(&mut self, buf: &[u8]) {
        if buf == CAR {
            self.cars += 1;
            return;
        }
        match decode(buf) {
            Some(true) => self.trades += 1,
            Some(false) => self.books += 1,
            None => self.errors += 1,
        }
    }

    const fn total(&self) -> u64 {
        self.trades + self.books + self.cars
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
    const USAGE: &str = "usage: live <aeron-dir> [--allow-terminate]";
    let mut args = std::env::args().skip(1);
    let dir = args.next().ok_or(USAGE)?;
    // Aeron's default termination validator denies every request.
    let allow_terminate = match args.next().as_deref() {
        None => false,
        Some("--allow-terminate") => true,
        Some(_) => return Err(USAGE.into()),
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let terminated = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));
    let stop = running.clone();
    ctrlc::set_handler(move || stop.store(false, Ordering::SeqCst))?;

    let mtu = derive_ipc_mtu();
    let driver_dir = cformat!("{dir}");
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|ctx| {
        if allow_terminate {
            ctx.set_driver_termination_validator(Some(|_: &mut [u8]| true))?;
            // The request only calls this: the sample winds down, then drops
            // the driver, as on a signal.
            let (running, terminated) = (running.clone(), terminated.clone());
            ctx.set_driver_termination_hook(Some(move || {
                terminated.store(true, Ordering::SeqCst);
                running.store(false, Ordering::SeqCst);
            }))?;
        }
        ctx.set_dir(&driver_dir)?;
        // Refuse a directory another live driver owns instead of deleting it.
        ctx.set_dir_delete_on_start(false)?;
        ctx.set_ipc_mtu_length(mtu).map(drop)
    })?;
    // One client per publisher and consumer, each named, as separate processes
    // would be. Declared after the driver, so they close before it.
    let mut clients = Vec::new();
    let mut client = |name: &CStr| -> Result<ergo_aeron::Aeron, ergo_aeron::AeronCError> {
        let ctx = ergo_aeron::AeronContext::new()?;
        ctx.set_dir(&driver_dir)?;
        ctx.set_client_name(name)?;
        // A client that loses its driver ends the sample.
        ctx.exit_on_error()?;
        let aeron = ergo_aeron::Aeron::new(&ctx)?;
        aeron.start()?;
        clients.push((aeron.clone(), ctx));
        Ok(aeron)
    };
    // A free port, so a second sample (another checkout) does not collide.
    let port = ergo_aeron::testing::find_unused_udp_port(40456).ok_or("no free UDP port")?;
    let udp = cformat!("aeron:udp?endpoint=localhost:{port}|alias=eth-book");
    // One entry per publisher: client name, channel, stream, whether it sends books.
    let publisher_specs: [(&CStr, &CStr, i32, bool); 4] = [
        (c"trade-publisher-a", TRADES, 1001, false),
        (c"trade-publisher-b", TRADES, 1001, false),
        (c"book-publisher", BTC_BOOK, 1002, true),
        (c"udp-book-publisher", &udp, 1003, true),
    ];
    // One entry per consumer: client name, channel, stream.
    let consumer_specs: [(&CStr, &CStr, i32); 5] = [
        (c"trade-consumer-a", TRADES, 1001),
        (c"trade-consumer-b", TRADES, 1001),
        (c"book-consumer", BTC_BOOK, 1002),
        (c"udp-book-consumer", &udp, 1003),
        (c"car-consumer", CARS, 1004),
    ];
    // Consumers first, so every publication has them from its first message.
    let mut consumers = Vec::new();
    for (name, channel, stream) in consumer_specs {
        let subscription =
            client(name)?.add_subscription(channel, stream, Duration::from_secs(5))?;
        let assembler = ergo_aeron::AeronFragmentClosureAssembler::new()?;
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
    let cars = client(c"car-publisher")?
        .async_add_exclusive_publication(CARS, 1004)?
        .poll_blocking(Duration::from_secs(5))?;
    #[cfg(feature = "archive")]
    sessions.push(cars.get_constants()?.session_id());
    let mut cars_sent = 0_u64;
    println!("driver {}", driver.dir());
    // The archive publishes recording events only while someone subscribes.
    #[cfg(feature = "archive")]
    let events = client(c"events-watcher")?.add_subscription(
        c"aeron:ipc?alias=recording-events",
        30,
        Duration::from_secs(5),
    )?;
    #[cfg(feature = "archive")]
    let mut events_assembler = ergo_aeron::AeronFragmentClosureAssembler::new()?;
    // Held to the end: the archive client records while it is open.
    #[cfg(feature = "archive")]
    let recording = record(
        &driver_dir,
        &[(TRADES, 1001), (BTC_BOOK, 1002), (&udp, 1003), (CARS, 1004)],
        &running,
    )?;
    // Whether the archive has written data from every publisher.
    #[cfg(feature = "archive")]
    let recorded = || {
        use ergo_aeron::RecordingPos;
        let counters = recording.1.counters_reader();
        sessions.iter().all(|&session| {
            RecordingPos::find_counter_id_by_session(&counters, session, None)
                .is_some_and(|id| counters.get_counter_value(id).is_ok_and(|p| p > 0))
        })
    };
    #[cfg(not(feature = "archive"))]
    let recorded = || true;

    let mut sequence = 0_u64;
    let mut next = Instant::now();
    let mut drain_until = None;
    let mut ready = false;
    // Set once the periodic archive request has had its first answer.
    let asked = Arc::new(AtomicBool::new(!cfg!(feature = "archive")));
    #[cfg(feature = "archive")]
    let mut query_thread = None;
    let mut idle = BackoffIdleStrategy::new();
    let result = (|| -> Result<(), Box<dyn Error + Send + Sync>> {
        loop {
            let stopping = !running.load(Ordering::SeqCst);
            if !stopping && Instant::now() >= next {
                next += PERIOD;
                sequence += 1;
                for (stream, books, publisher) in &mut publishers {
                    publish(publisher, sequence, *books, *stream == 1003)?;
                }
                cars_sent += u64::from(cars.offer(CAR).is_ok());
            }
            let mut fragments = 0;
            for (_, subscription, assembler, received) in &mut consumers {
                fragments += assembler.poll(subscription, |buf, _| received.on_message(buf), 16)?;
            }
            #[cfg(feature = "archive")]
            events_assembler.poll(&events, |_, _| {}, 16)?;
            #[cfg(feature = "archive")]
            if !stopping && query_thread.is_none() && recorded() {
                query_thread = Some(query(
                    driver.dir().to_owned(),
                    running.clone(),
                    asked.clone(),
                ));
            }
            if !ready
                && consumers.iter().all(|c| c.3.total() >= 20)
                && recorded()
                && asked.load(Ordering::SeqCst)
            {
                ready = true;
                println!("ready: every consumer has 20 messages");
            }
            if stopping {
                let deadline =
                    *drain_until.get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
                let drained = consumers
                    .iter()
                    .all(|c| c.3.total() >= published(&publishers, cars_sent, c.0));
                if drained || Instant::now() >= deadline {
                    break;
                }
            }
            idle.idle(fragments);
        }

        if terminated.load(Ordering::SeqCst) {
            println!("stopping on a driver terminate request");
        }
        let mut complete = true;
        for (index, (stream, _, _, received)) in consumers.iter().enumerate() {
            let sent = published(&publishers, cars_sent, *stream);
            println!(
                "consumer {index} stream {stream}: published={sent} received={} trades={} books={} cars={} decode_errors={}",
                received.total(),
                received.trades,
                received.books,
                received.cars,
                received.errors
            );
            complete &= sent > 0 && received.total() == sent && received.errors == 0;
        }
        if !complete {
            return Err("a consumer did not decode every published message".into());
        }
        Ok(())
    })();

    #[cfg(feature = "archive")]
    if let Some(query_thread) = query_thread {
        // Keep the driver alive until the query client has closed, including on errors.
        running.store(false, Ordering::SeqCst);
        let query_result = match query_thread.join() {
            Ok(result) => result,
            Err(_) => Err("archive query thread panicked".into()),
        };
        return match (result, query_result) {
            (Err(sample), Err(query)) => {
                Err(format!("{sample}; archive query failed: {query}").into())
            }
            (sample, query) => sample.and(query),
        };
    }
    result
}

/// An archive control session and the client it runs on, which it needs open.
#[cfg(feature = "archive")]
type Session = (
    ergo_aeron::AeronArchive,
    ergo_aeron::Aeron,
    ergo_aeron::AeronContext,
);

/// Connect to the archive on the driver in `dir`, waiting for it to start, as
/// the client `name`. Returns `None` if shutdown is requested while connecting.
#[cfg(feature = "archive")]
fn connect(
    dir: &CStr,
    name: &CStr,
    running: &AtomicBool,
) -> Result<Option<Session>, Box<dyn Error + Send + Sync>> {
    use ergo_aeron::{Aeron, AeronArchiveContext, AeronContext};

    let context = AeronContext::new()?;
    context.set_dir(dir)?;
    context.set_client_name(name)?;
    context.exit_on_error()?;
    let aeron = Aeron::new(&context)?;
    aeron.start()?;
    let archive_context = AeronArchiveContext::new()?;
    archive_context.set_aeron(&aeron)?;
    archive_context.set_control_request_channel(c"aeron:ipc?alias=archive-request")?;
    archive_context.set_control_response_channel(c"aeron:ipc?alias=archive-response")?;
    // The JVM may still be starting; Aeron's default gives it only 10 s.
    archive_context.set_message_timeout(Duration::from_secs(30))?;
    // Not `poll_blocking`, which cannot be stopped. `poll` fails at the
    // message timeout.
    let connecting = archive_context.async_connect()?;
    let archive = loop {
        if !running.load(Ordering::SeqCst) {
            return Ok(None);
        }
        if let Some(archive) = connecting.poll()? {
            break archive;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    Ok(Some((archive, aeron, context)))
}

/// Record each `(channel, stream)` as the local publications send it.
#[cfg(feature = "archive")]
fn record(
    dir: &CStr,
    streams: &[(&CStr, i32)],
    running: &AtomicBool,
) -> Result<Session, Box<dyn Error + Send + Sync>> {
    let session =
        connect(dir, c"recorder", running)?.ok_or("stopped while connecting to the archive")?;
    for &(channel, stream) in streams {
        // shortcut: a call already waiting on a dead archive still takes the
        // message timeout; use the async recording requests if that matters.
        if !running.load(Ordering::SeqCst) {
            return Err("stopped while starting to record".into());
        }
        session.0.start_recording(
            channel,
            stream,
            ergo_aeron::SourceLocation::Local,
            ergo_aeron::AutoStop::Disabled,
        )?;
        println!("recording stream {stream}");
    }
    Ok(session)
}

/// Ask the archive for a position twice a second, so its control streams
/// have something to show. An in-flight request can take up to the archive
/// message timeout to finish.
#[cfg(feature = "archive")]
fn query(
    dir: String,
    running: Arc<AtomicBool>,
    asked: Arc<AtomicBool>,
) -> std::thread::JoinHandle<Result<(), Box<dyn Error + Send + Sync>>> {
    std::thread::spawn(move || {
        let result = (|| {
            let Some(session) = connect(&cformat!("{dir}"), c"archive-query", &running)? else {
                return Ok(());
            };
            while running.load(Ordering::SeqCst) {
                session.0.get_max_recorded_position(0)?;
                asked.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(500));
            }
            Ok(())
        })();
        if result.is_err() {
            running.store(false, Ordering::SeqCst);
        }
        result
    })
}

type Publisher = (i32, bool, ClaimPublisher<AeronPublication>);

/// Messages committed on `stream`, by all its publishers; `cars` are
/// stream 1004's.
fn published(publishers: &[Publisher], cars: u64, stream: i32) -> u64 {
    if stream == 1004 {
        return cars;
    }
    publishers
        .iter()
        .filter(|p| p.0 == stream)
        .map(|p| p.2.counters().published)
        .sum()
}

/// One made-up `L2Book` or `Trade`. A `deep` book is another instrument at
/// other prices and depth, so no two streams read alike.
fn publish(
    publisher: &mut ClaimPublisher<AeronPublication>,
    sequence: u64,
    book: bool,
    deep: bool,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos())?;
    let (symbol, base, depth) = if deep {
        ("ETHUSDT", 250_000, 5)
    } else {
        (SYMBOL, 5_000_000, 2)
    };
    let mid = base + i64::try_from(sequence * 37 % 101)?;
    let level = |price, size| Level {
        price: WireDec::new(price, -2),
        size: WireDec::new(size, -3),
    };
    let bids: Vec<_> = (1..=depth).map(|i| level(mid - i, 250 * i)).collect();
    let asks: Vec<_> = (1..=depth).map(|i| level(mid + i, 100 * i)).collect();
    publisher.publish(&if !book {
        NormalizedEventRef::Trade {
            symbol,
            exchange_ts_ns: now,
            receive_ts_ns: now,
            sequence,
            price: WireDec::new(mid, -2),
            size: WireDec::new(i64::try_from(1 + sequence % 9)?, -3),
            is_buy: sequence.is_multiple_of(2),
        }
    } else {
        NormalizedEventRef::L2Book {
            symbol,
            exchange_ts_ns: now,
            receive_ts_ns: now,
            sequence,
            bids: &bids,
            asks: &asks,
        }
    });
    Ok(())
}
