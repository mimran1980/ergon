//! The cost of the session client's hot calls over the same work written by
//! hand on ergo-aeron: claim and offer on ingress, and polls of egress.
//!
//! Everything runs on one thread over IPC on an embedded driver, with the
//! example playing the leader, so no Java and no network is involved. Each arm
//! checks what it sent or received before its time counts.
//!
//! ```bash
//! cargo run --release -p ergo-aeron-cluster-test-harness --example client_hot_path
//! # Instructions per call, on Linux; each arm is one symbol:
//! valgrind --tool=callgrind --fair-sched=yes --toggle-collect='*arm_poll_client*' <binary> 20
//! ```
//!
//! Without `--fair-sched` this thread's spins starve the driver's, which adds
//! retries to the count or times out.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "batch times and quantile indices are far below 2^52"
)]

use std::error::Error;
use std::hint::black_box;
use std::time::{Duration, Instant};

use ergo_aeron::{
    Aeron, AeronContext, AeronControlledFragmentClosureAssembler,
    AeronControlledFragmentHandlerAction, AeronDriver, AeronDriverContext,
    AeronExclusivePublication, AeronSubscription, cformat,
};
use ergo_aeron_cluster::cluster_codec_types::{
    AnyMessage, EventCode, SessionEventEncoder, SessionEventFixedFields,
    SessionMessageHeaderDecoder, SessionMessageHeaderEncoder,
};
use ergo_aeron_cluster::{
    AeronCluster, ControlledAction, ControlledEgressListener, EgressListener, SessionBuilder,
};

const IPC: &str = "aeron:ipc?term-length=4m";
const SESSION: i64 = 7;
const TERM: i64 = 1;
/// Calls in one timed batch: far more than a clock read, far less than a term.
const BATCH: usize = 256;
const WAIT: Duration = Duration::from_secs(5);
const HEADER: usize = AeronCluster::SESSION_HEADER_LENGTH;

type Fallible<T = ()> = Result<T, Box<dyn Error>>;

#[derive(Default)]
struct Sum {
    messages: usize,
    bytes: u64,
}

impl Sum {
    fn add(&mut self, payload: &[u8]) {
        self.messages += 1;
        self.bytes += u64::from(payload[0]) + payload.len() as u64;
    }
}

impl EgressListener for Sum {
    fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) {
        self.add(payload);
    }
}

impl ControlledEgressListener for Sum {
    fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) -> ControlledAction {
        self.add(payload);
        ControlledAction::Continue
    }
}

/// Sends `BATCH` messages. `send` answers false when the claim must be made
/// again: at once at the end of a term, and after a sleep when the driver is
/// late to move the window on, so that a busy host adds no spins to the count.
fn send_all(mut send: impl FnMut() -> Fallible<bool>) -> Fallible {
    let mut accepted = 0;
    let mut refused = false;
    while accepted < BATCH {
        if send()? {
            accepted += 1;
            refused = false;
        } else {
            if refused {
                std::thread::sleep(Duration::from_millis(1));
            }
            refused = true;
        }
    }
    Ok(())
}

#[inline(never)]
fn arm_claim_raw(publication: &AeronExclusivePublication, payload: &[u8]) -> Fallible {
    send_all(|| {
        let payload = black_box(payload);
        let mut claim = match publication.try_claim(HEADER + payload.len()) {
            Ok(claim) => claim,
            Err(error) if error.is_retryable() => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let data = claim.data();
        SessionMessageHeaderEncoder::wrap_into_claim(&mut data[..HEADER])?
            .leadership_term_id(TERM)
            .cluster_session_id(SESSION)
            .timestamp(0);
        data[HEADER..].copy_from_slice(payload);
        black_box(claim.commit());
        Ok(true)
    })
}

#[inline(never)]
fn arm_claim_client(client: &mut AeronCluster, payload: &[u8]) -> Fallible {
    send_all(|| {
        let payload = black_box(payload);
        let mut claim = match client.try_claim(payload.len()) {
            Ok(claim) => claim,
            Err(error) if error.is_retryable() => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        claim.payload_mut().copy_from_slice(payload);
        black_box(claim.commit()?);
        Ok(true)
    })
}

#[inline(never)]
fn arm_offer_client(client: &mut AeronCluster, payload: &[u8]) -> Fallible {
    send_all(|| match client.offer(black_box(payload)) {
        Ok(position) => {
            black_box(position);
            Ok(true)
        }
        Err(error) if error.is_retryable() => Ok(false),
        Err(error) => Err(error.into()),
    })
}

#[inline(never)]
fn arm_poll_raw(
    assembler: &mut AeronControlledFragmentClosureAssembler,
    egress: &AeronSubscription,
    sum: &mut Sum,
) -> Fallible {
    while sum.messages < BATCH {
        assembler.poll(
            egress,
            |data, _| {
                if let Ok(header) = SessionMessageHeaderDecoder::try_decode(data, 0)
                    && header.cluster_session_id() == SESSION
                {
                    EgressListener::on_message(sum, SESSION, header.timestamp(), &data[HEADER..]);
                }
                AeronControlledFragmentHandlerAction::AERON_ACTION_CONTINUE
            },
            10,
        )?;
    }
    Ok(())
}

#[inline(never)]
fn arm_poll_client(client: &mut AeronCluster, sum: &mut Sum) -> Fallible {
    while sum.messages < BATCH {
        client.poll(sum, 10)?;
    }
    Ok(())
}

#[inline(never)]
fn arm_poll_controlled(client: &mut AeronCluster, sum: &mut Sum) -> Fallible {
    while sum.messages < BATCH {
        client.controlled_poll_egress(sum, 10)?;
    }
    Ok(())
}

#[inline(never)]
fn arm_empty_raw(
    assembler: &mut AeronControlledFragmentClosureAssembler,
    egress: &AeronSubscription,
) -> Fallible {
    for _ in 0..BATCH {
        black_box(assembler.poll(
            egress,
            |_, _| AeronControlledFragmentHandlerAction::AERON_ACTION_CONTINUE,
            10,
        )?);
    }
    Ok(())
}

#[inline(never)]
fn arm_empty_client(client: &mut AeronCluster, sum: &mut Sum) -> Fallible {
    for _ in 0..BATCH {
        black_box(client.poll(sum, 10)?);
    }
    Ok(())
}

/// Reads `BATCH` messages off `subscription`, checking each one's header and
/// payload.
fn drain(subscription: &AeronSubscription, payload: &[u8]) -> Fallible {
    let mut good = 0;
    let deadline = Instant::now() + WAIT;
    while good < BATCH {
        subscription.poll_fragments(
            |data, _| {
                if let Ok(header) = SessionMessageHeaderDecoder::decode(data, 0)
                    && header.cluster_session_id() == SESSION
                    && header.leadership_term_id() == TERM
                    && data.get(HEADER..) == Some(payload)
                {
                    good += 1;
                }
            },
            BATCH,
        )?;
        if Instant::now() > deadline {
            return Err(format!("{good} of {BATCH} messages arrived").into());
        }
    }
    Ok(())
}

fn offer(publication: &AeronExclusivePublication, message: &[u8]) -> Fallible {
    let deadline = Instant::now() + WAIT;
    while let Err(error) = publication.offer(message) {
        if !error.is_retryable() || Instant::now() > deadline {
            return Err(error.into());
        }
    }
    Ok(())
}

fn send_batch(publication: &AeronExclusivePublication, message: &[u8]) -> Fallible {
    (0..BATCH).try_for_each(|_| offer(publication, message))
}

fn check(sum: &Sum, payload: &[u8]) -> Fallible {
    let bytes = BATCH as u64 * (u64::from(payload[0]) + payload.len() as u64);
    if (sum.messages, sum.bytes) == (BATCH, bytes) {
        Ok(())
    } else {
        Err(format!(
            "the listener saw {} messages, {} bytes",
            sum.messages, sum.bytes
        )
        .into())
    }
}

/// A session with this thread as the leader, on `ingress_stream` and the
/// stream after it: the client, the leader's ingress subscription and its
/// egress publication.
fn session(
    aeron: &Aeron,
    ingress_stream: i32,
) -> Fallible<(AeronCluster, AeronSubscription, AeronExclusivePublication)> {
    let channel = cformat!("{IPC}");
    let leader = aeron.add_subscription(&channel, ingress_stream, WAIT)?;
    let egress = aeron.add_exclusive_publication(&channel, ingress_stream + 1, WAIT)?;
    let mut connecting = SessionBuilder::default()
        .ingress_channel(IPC)?
        .egress_channel(IPC)?
        .ingress_stream_id(ingress_stream)
        .egress_stream_id(ingress_stream + 1)
        .aeron(aeron.clone())
        .connect_async("");
    while connecting.poll()? {
        let mut request = None;
        leader.poll_fragments(
            |data, _| {
                if let Ok(AnyMessage::SessionConnectRequest(connect)) = AnyMessage::decode(data, 0)
                {
                    request = Some(connect.correlation_id());
                }
            },
            1,
        )?;
        if let Some(correlation_id) = request {
            let mut frame = [0; 128];
            let ok = SessionEventEncoder::wrap_and_apply_header(&mut frame, 0)
                .fixed(&SessionEventFixedFields {
                    correlation_id,
                    cluster_session_id: SESSION,
                    leadership_term_id: TERM,
                    leader_member_id: 0,
                    code: EventCode::OK,
                    version: Some(0),
                    leader_heartbeat_timeout_ns: None,
                })
                .detail(b"")?;
            offer(&egress, ok.as_bytes_with_header())?;
        }
    }
    Ok((connecting.finish()?, leader, egress))
}

fn main() -> Fallible {
    let batches = std::env::args().nth(1).map_or(Ok(20_000), |n| n.parse())?;
    let dir = std::env::temp_dir().join(format!("client-hot-path-{}", std::process::id()));
    let dir = cformat!("{}", dir.display());
    let driver_ctx = AeronDriverContext::new()?;
    driver_ctx.set_dir(&dir)?;
    driver_ctx.set_dir_delete_on_start(true)?;
    driver_ctx.set_dir_delete_on_shutdown(true)?;
    let _driver = AeronDriver::launch_embedded(driver_ctx)?;
    let ctx = AeronContext::new()?;
    ctx.set_dir(&dir)?;
    let aeron = Aeron::new(&ctx)?;
    aeron.start()?;

    let (mut client, leader, egress) = session(&aeron, 101)?;
    // A session's first poll fixes its mode, so controlled polls need another.
    let (mut controlled, _controlled_leader, controlled_egress) = session(&aeron, 111)?;
    let raw_channel = cformat!("{IPC}");
    let raw_in = aeron.add_subscription(&raw_channel, 201, WAIT)?;
    let raw_out = aeron.add_exclusive_publication(&raw_channel, 201, WAIT)?;
    let mut assembler = AeronControlledFragmentClosureAssembler::new()?;

    let payload = [3u8; 64];
    let mut message = vec![0; HEADER];
    SessionMessageHeaderEncoder::wrap_and_apply_header(&mut message, 0)
        .leadership_term_id(TERM)
        .cluster_session_id(SESSION)
        .timestamp(0);
    message.extend_from_slice(&payload);

    let mut samples: [(&str, Vec<f64>); 8] = [
        ("claim_raw", Vec::with_capacity(batches)),
        ("claim_client", Vec::with_capacity(batches)),
        ("offer_client", Vec::with_capacity(batches)),
        ("poll_raw", Vec::with_capacity(batches)),
        ("poll_client", Vec::with_capacity(batches)),
        ("poll_controlled", Vec::with_capacity(batches)),
        ("empty_raw", Vec::with_capacity(batches)),
        ("empty_client", Vec::with_capacity(batches)),
    ];
    let mut time = |arm: usize, run: &mut dyn FnMut() -> Fallible| -> Fallible {
        let started = Instant::now();
        run()?;
        let nanos = started.elapsed().as_nanos() as f64;
        samples[arm].1.push(nanos / BATCH as f64);
        Ok(())
    };

    // The arms take turns, so a slow spell on the host falls on all of them.
    for batch in 0..batches {
        // The window holds 32 rounds twice over. Give the driver time to move it
        // on, so that no arm meets back pressure.
        if batch % 32 == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        time(0, &mut || arm_claim_raw(&raw_out, &payload))?;
        drain(&raw_in, &payload)?;
        time(1, &mut || arm_claim_client(&mut client, &payload))?;
        drain(&leader, &payload)?;
        time(2, &mut || arm_offer_client(&mut client, &payload))?;
        drain(&leader, &payload)?;

        send_batch(&raw_out, &message)?;
        let mut sum = Sum::default();
        time(3, &mut || arm_poll_raw(&mut assembler, &raw_in, &mut sum))?;
        check(&sum, &payload)?;
        send_batch(&egress, &message)?;
        let mut sum = Sum::default();
        time(4, &mut || arm_poll_client(&mut client, &mut sum))?;
        check(&sum, &payload)?;
        send_batch(&controlled_egress, &message)?;
        let mut sum = Sum::default();
        time(5, &mut || arm_poll_controlled(&mut controlled, &mut sum))?;
        check(&sum, &payload)?;

        time(6, &mut || arm_empty_raw(&mut assembler, &raw_in))?;
        let mut sum = Sum::default();
        time(7, &mut || arm_empty_client(&mut client, &mut sum))?;
    }

    println!("ns per call, mean over batches of {BATCH}, 64-byte payload");
    println!("arm              n        min    p50    p99    p99.99 max");
    for (name, ns) in &mut samples {
        ns.sort_by(f64::total_cmp);
        let at = |q: f64| ns[((ns.len() - 1) as f64 * q) as usize];
        println!(
            "{name:<16} {:<8} {:<6.2} {:<6.2} {:<6.2} {:<6.2} {:.2}",
            ns.len(),
            at(0.0),
            at(0.5),
            at(0.99),
            at(0.9999),
            at(1.0)
        );
    }
    Ok(())
}
