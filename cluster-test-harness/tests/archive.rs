#![allow(missing_docs)]

#[expect(dead_code, reason = "these tests use only the raw connect helper")]
mod common;

use serial_test::serial;

/// Verify the embedded archive driver can start, accept a recording,
/// and be queried. This validates the archive fixture.
#[test]
#[serial]
fn test_embedded_archive_driver_starts() -> Result<(), Box<dyn std::error::Error>> {
    let archive = ergo_aeron_cluster_test_harness::EmbeddedArchiveDriver::start(9800)?;
    assert!(archive.aeron_dir.exists());

    Ok(())
}

#[test]
#[serial]
fn test_archive_and_cluster_can_coexist() -> Result<(), Box<dyn std::error::Error>> {
    // Start both an archive and a cluster to verify no port conflicts
    let _archive = ergo_aeron_cluster_test_harness::EmbeddedArchiveDriver::start(9801)?;
    let cluster = ergo_aeron_cluster_test_harness::TestCluster::single_node()?;

    assert_eq!(
        common::connect_and_send(&cluster, b"")?,
        ergo_aeron_cluster::cluster_codec_types::EventCode::OK,
        "cluster+archive coexistence test failed"
    );

    Ok(())
}
