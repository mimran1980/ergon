//! The three commands of a request for quote (create, quote, accept), encoded
//! with codecs generated from the Aeron Cookbook's schema
//! (`aeron-io/aeron-cookbook-code`, schema 101).
//!
//! The test cluster here runs an echo service, which knows nothing of quotes:
//! the example shows only that each command crosses the cluster and comes back
//! whole. `rfq_roundtrip` talks to the Cookbook's own service.
//!
//! ```bash
//! cargo run --example rfq_client --features test-harness
//! ```

use cluster_rfq::correlation;
use cluster_rfq::rfq_codec::{
    AcceptRfqCommandEncoder, CreateRfqCommandEncoder, QuoteRfqCommandEncoder, Side,
};
use cluster_rfq::tutorial::{REPLY_TIMEOUT, Unanswered, exchange};
use ergo_aeron_cluster::SessionBuilder;
use ergo_aeron_cluster_test_harness::TestCluster;

const REQUESTER: i32 = 500;
const RESPONDER: i32 = 501;
const RFQ_ID: i32 = 1;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut create = [0u8; CreateRfqCommandEncoder::compute_length_with_header()];
    CreateRfqCommandEncoder::try_wrap_and_apply_header(&mut create, 0)?
        .correlation(correlation("create-rfq-001"))
        .expire_time_ms(60_000)
        .quantity(1000)
        .requester_side(Side::BUY)
        .cusip(*b"123456789")
        .requester_user_id(REQUESTER);

    let mut quote = [0u8; QuoteRfqCommandEncoder::compute_length_with_header()];
    QuoteRfqCommandEncoder::try_wrap_and_apply_header(&mut quote, 0)?
        .correlation(correlation("quote-rfq-001"))
        .rfq_id(RFQ_ID)
        .responder_user_id(RESPONDER)
        .price(100_000);

    let mut accept = [0u8; AcceptRfqCommandEncoder::compute_length_with_header()];
    AcceptRfqCommandEncoder::try_wrap_and_apply_header(&mut accept, 0)?
        .correlation(correlation("accept-rfq-001"))
        .rfq_id(RFQ_ID)
        .accept_user_id(REQUESTER);

    let cluster = TestCluster::single_node()?;
    let mut client = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel(&cluster.egress_channel)?
        .connect(&cluster.aeron_dir().to_string_lossy())?;
    println!("connected: session={}", client.cluster_session_id());

    let names = ["CreateRfqCommand", "QuoteRfqCommand", "AcceptRfqCommand"];
    let commands: [&[u8]; 3] = [&create, &quote, &accept];
    let echoed = exchange(
        &mut client,
        &commands,
        REPLY_TIMEOUT,
        Unanswered::Fail,
        |n, payload| (payload == commands[n]).then_some(names[n]),
    )?;
    println!("echoed: {echoed:?}");
    client.close()?;
    Ok(())
}
