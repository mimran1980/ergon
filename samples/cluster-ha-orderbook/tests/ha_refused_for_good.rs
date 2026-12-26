//! A publish that can never succeed is an error, not a dropped message.

#![cfg(feature = "test-harness")]

use std::error::Error;

use cluster_ha_orderbook::market::{L2Snapshot, Level, WireDec};
use cluster_ha_orderbook::publish::{AeronClusterIngress, ClusterBookPublisher, PublishOutcome};
use ergo_aeron_cluster::{AeronCluster, ClusterError, SessionBuilder};
use ergo_aeron_cluster_test_harness::TestCluster;
use serial_test::serial;

fn book(levels: usize) -> L2Snapshot {
    let level = Level {
        price: WireDec::new(500, -2),
        size: WireDec::new(1, -4),
    };
    L2Snapshot {
        epoch: 1,
        sequence: 1,
        symbol: "BTCUSDT".to_owned(),
        exchange_ts_ns: 1_000,
        bids: vec![level; levels],
        asks: vec![],
    }
}

fn publish(client: &mut AeronCluster, levels: usize) -> Result<PublishOutcome, ClusterError> {
    ClusterBookPublisher::new(AeronClusterIngress { cluster: client })
        .publish_snapshot(&book(levels), 1_100)
}

#[test]
#[serial]
fn a_closed_session_and_an_oversized_book_are_not_dropped_messages() -> Result<(), Box<dyn Error>> {
    let cluster = TestCluster::single_node()?;
    let mut client = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel(&cluster.egress_channel)?
        .connect(&cluster.aeron_dir().to_string_lossy())?;
    assert_eq!(publish(&mut client, 1)?, PublishOutcome::Published);

    // A claim is one frame, and a level takes more than one byte of it.
    let too_deep = client.ingress_max_payload_length();
    let oversized = publish(&mut client, too_deep);
    assert!(
        matches!(oversized, Err(ClusterError::PayloadTooLarge { .. })),
        "{oversized:?}"
    );

    client.close()?;
    let closed = publish(&mut client, 1);
    assert!(
        matches!(closed, Err(ClusterError::SessionClosed)),
        "{closed:?}"
    );
    Ok(())
}
