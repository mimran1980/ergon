#![allow(missing_docs)]

#[expect(dead_code, reason = "these tests use only the raw connect helper")]
mod common;

use ergo_aeron::cformat;
use ergo_aeron_cluster::cluster_codec_types::EventCode;
use serial_test::serial;
use std::time::Duration;

#[test]
#[serial]
fn test_connect_and_receive_session_event_ok() -> Result<(), Box<dyn std::error::Error>> {
    let cluster = ergo_aeron_cluster_test_harness::TestCluster::single_node()?;
    let dir_cstr = cformat!("{}", cluster.aeron_dir().display());
    eprintln!("AERON_DIR={}", cluster.aeron_dir().display());

    let ctx = ergo_aeron::AeronContext::new()?;
    ctx.set_dir(&dir_cstr)?;
    let a = ergo_aeron::Aeron::new(&ctx)?;
    a.start()?;

    // ergo-aeron's static IPC constant (do not invent another c"aeron:ipc").
    let ipc = ergo_aeron_cluster::AERON_IPC_STREAM;

    // Diagnostic
    let _ds = a.add_subscription(ipc, 999, Duration::from_secs(3))?;
    let dp = a.add_publication(ipc, 999, Duration::from_secs(3))?;
    assert!(dp.offer(b"t").is_ok(), "IPC diag");

    assert_eq!(common::connect_and_send(&cluster, b"")?, EventCode::OK);

    Ok(())
}
