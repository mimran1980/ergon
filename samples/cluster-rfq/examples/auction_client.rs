//! Bids in an auction run by Aeron's own `BasicAuctionClusteredService`,
//! ported from `BasicAuctionClusterClient.java`.
//!
//! The service keeps the best bid, and a bid wins only when its price is
//! higher.
//!
//! ```bash
//! cargo run --example auction_client --features test-harness
//! ```

use cluster_rfq::tutorial::{REPLY_TIMEOUT, Unanswered, exchange};
use ergo_aeron_cluster::SessionBuilder;
use ergo_aeron_cluster_test_harness::TestCluster;

/// A bid is three little-endian `int64`s: correlation id, customer, price.
fn encode_bid(id: i64, customer: i64, price: i64) -> Vec<u8> {
    [id, customer, price].map(i64::to_le_bytes).concat()
}

/// The service's answer to one bid.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    id: i64,
    best_customer: i64,
    best_price: i64,
    won: bool,
}

/// The bid's id, the best customer and price so far, and one byte: 1 if it won.
fn decode_outcome(payload: &[u8]) -> Option<Outcome> {
    let (id, rest) = payload.split_first_chunk()?;
    let (best_customer, rest) = rest.split_first_chunk()?;
    let (best_price, rest) = rest.split_first_chunk()?;
    Some(Outcome {
        id: i64::from_le_bytes(*id),
        best_customer: i64::from_le_bytes(*best_customer),
        best_price: i64::from_le_bytes(*best_price),
        won: *rest.first()? == 1,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cluster = TestCluster::single_node_auction()?;
    let mut client = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel(&cluster.egress_channel)?
        .connect(&cluster.aeron_dir().to_string_lossy())?;
    println!("connected: session={}", client.cluster_session_id());

    let bids = [
        encode_bid(0, 100, 110),
        encode_bid(1, 200, 110),
        encode_bid(2, 200, 120),
    ];
    let messages = bids.each_ref().map(Vec::as_slice);
    // A winning bid sent twice loses to itself, so it is not sent again.
    let outcomes = exchange(
        &mut client,
        &messages,
        REPLY_TIMEOUT,
        Unanswered::Fail,
        |n, payload| decode_outcome(payload).filter(|outcome| usize::try_from(outcome.id) == Ok(n)),
    )?;
    // The second bid only equals the best price, so it loses.
    let expected = [(100, 110, true), (100, 110, false), (200, 120, true)];
    for (outcome, (best_customer, best_price, won)) in outcomes.iter().zip(expected) {
        println!("{outcome:?}");
        let expected = Outcome {
            id: outcome.id,
            best_customer,
            best_price,
            won,
        };
        if *outcome != expected {
            return Err(format!("expected {expected:?}").into());
        }
    }
    client.close()?;
    Ok(())
}
