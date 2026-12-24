#![allow(missing_docs)]
//! Live 3-node spawn/connect coverage against the Java `ClusterLauncher`.

#[expect(dead_code, reason = "these tests use only the raw connect helper")]
mod common;

use ergo_aeron_cluster::cluster_codec_types::EventCode;
use ergo_aeron_cluster_test_harness::TestCluster;
use serial_test::serial;

#[test]
#[serial]
fn test_three_node_cluster_spawns() -> Result<(), Box<dyn std::error::Error>> {
    let cluster = TestCluster::three_node()?;
    assert!(cluster.ingress_channel.contains("aeron:udp"));
    assert!(cluster.egress_channel.contains("aeron:udp"));

    Ok(())
}

#[test]
#[serial]
fn test_connect_to_three_node_cluster() -> Result<(), Box<dyn std::error::Error>> {
    let cluster = TestCluster::three_node()?;
    // The request goes to node 0, which answers as the leader or redirects.
    let answer = common::connect_and_send(&cluster, b"")?;
    assert!(
        matches!(answer, EventCode::OK | EventCode::REDIRECT),
        "3-node connect answered {answer:?}"
    );

    Ok(())
}
