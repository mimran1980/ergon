//! Adds an instrument to the Aeron Cookbook's RFQ cluster and creates an RFQ
//! on it, checking the service's answer to each command.
//!
//! Needs that cluster running. Launch it on Java 25 (17 or newer; the book's
//! "Java for Archive and Cluster" page has the production options):
//!
//! ```bash
//! cd aeron-cookbook-code && ./gradlew :rfq:cluster:installDist
//! java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED \
//!   --add-opens java.base/java.util.zip=ALL-UNNAMED \
//!   -cp 'rfq/cluster/build/install/cluster/lib/*' com.aeroncookbook.rfq.ClusterApp
//! ```
//!
//! Then `cargo run --example rfq_roundtrip`. The client starts a media driver
//! of its own: on a cluster node's driver it would die with that node.

use cluster_rfq::correlation;
use cluster_rfq::rfq_codec::{
    AddInstrumentEncoder, AddInstrumentResultDecoder, BooleanType, CreateRfqCommandEncoder,
    CreateRfqConfirmEventDecoder, CreateRfqResult, RequestResult, Side,
};
use cluster_rfq::tutorial::{REPLY_TIMEOUT, Unanswered, exchange};
use ergo_aeron::{AeronDriver, AeronDriverContext, cformat};
use ergo_aeron_cluster::SessionBuilder;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CUSIP: [u8; 9] = *b"123456789";
/// One of the users the Cookbook's service knows.
const REQUESTER: i32 = 500;
const RFQ_LIFETIME: Duration = Duration::from_secs(60);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("rfq-roundtrip-{}", std::process::id()));
    let context = AeronDriverContext::new()?;
    context.set_dir(&cformat!("{}", dir.display()))?;
    context.set_dir_delete_on_shutdown(true)?;
    let _driver = AeronDriver::launch_embedded(context)?;
    let mut client = SessionBuilder::default()
        .ingress_channel("aeron:udp?endpoint=localhost:9002")?
        .egress_channel("aeron:udp?endpoint=localhost:19002")?
        .connect(&dir.to_string_lossy())?;
    println!("connected: session={}", client.cluster_session_id());

    let id = correlation("add-instrument-001");
    let mut add = [0u8; AddInstrumentEncoder::compute_length_with_header()];
    AddInstrumentEncoder::try_wrap_and_apply_header(&mut add, 0)?
        .correlation(id)
        .cusip(CUSIP)
        .enabled(BooleanType::TRUE)
        .min_size(1);
    // Adding the same instrument twice changes nothing.
    let results = exchange(
        &mut client,
        &[&add],
        REPLY_TIMEOUT,
        Unanswered::SendAgain,
        |_, payload| {
            let reply = AddInstrumentResultDecoder::try_decode(payload, 0).ok()?;
            (reply.correlation() == id).then(|| reply.result())
        },
    )?;
    println!("AddInstrument: {results:?}");
    if results != [RequestResult::SUCCESS] {
        return Err("the cluster refused the instrument".into());
    }

    let id = correlation("create-rfq-001");
    let expires = SystemTime::now().duration_since(UNIX_EPOCH)? + RFQ_LIFETIME;
    let mut create = [0u8; CreateRfqCommandEncoder::compute_length_with_header()];
    CreateRfqCommandEncoder::try_wrap_and_apply_header(&mut create, 0)?
        .correlation(id)
        .expire_time_ms(i64::try_from(expires.as_millis())?)
        .quantity(100)
        .requester_side(Side::BUY)
        .cusip(CUSIP)
        .requester_user_id(REQUESTER);
    // The service makes a new RFQ each time, whatever the correlation id.
    let results = exchange(
        &mut client,
        &[&create],
        REPLY_TIMEOUT,
        Unanswered::Fail,
        |_, payload| {
            let reply = CreateRfqConfirmEventDecoder::try_decode(payload, 0).ok()?;
            (reply.correlation() == id).then(|| reply.result())
        },
    )
    .map_err(|error| format!("no answer, so the RFQ may or may not exist: {error}"))?;
    println!("CreateRfq: {results:?}");
    if results != [CreateRfqResult::SUCCESS] {
        return Err("the cluster refused the RFQ".into());
    }
    client.close()?;
    Ok(())
}
