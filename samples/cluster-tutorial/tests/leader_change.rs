//! The tutorial's loop when a leader takes a message and dies without an answer.

use cluster_tutorial::{REPLY_TIMEOUT, Unanswered, exchange};
use ergo_aeron::{AeronDriver, AeronDriverContext, EmbeddedMediaDriver, cformat};
use ergo_aeron_cluster::{AeronCluster, ClusterError, SessionBuilder};
use ergo_aeron_cluster_test_harness::TestCluster;
use serial_test::serial;
use std::error::Error;
use std::time::Duration;

/// Connects through a driver of the client's own: the leader's dies with it.
fn connect(cluster: &TestCluster) -> Result<(EmbeddedMediaDriver, AeronCluster), Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("tutorial-{}", std::process::id()));
    let context = AeronDriverContext::new()?;
    context.set_dir(&cformat!("{}", dir.display()))?;
    context.set_dir_delete_on_start(true)?;
    context.set_dir_delete_on_shutdown(true)?;
    let driver = AeronDriver::launch_embedded(context)?;
    let client = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel("aeron:udp?endpoint=localhost:19400")?
        .message_timeout(Duration::from_secs(10))?
        .connect(&dir.to_string_lossy())?;
    Ok((driver, client))
}

#[test]
#[serial]
fn a_request_is_answered_by_the_next_leader() -> Result<(), Box<dyn Error>> {
    let cluster = TestCluster::three_node_halting()?;
    let (_driver, mut client) = connect(&cluster)?;
    let first_leader = client.leader_member_id();

    let messages: [&[u8]; 3] = [b"before", TestCluster::HALT_LEADER, b"after"];
    exchange(
        &mut client,
        &messages,
        REPLY_TIMEOUT,
        Unanswered::SendAgain,
        |n, payload| (payload == messages[n]).then_some(()),
    )?;

    assert_ne!(client.leader_member_id(), first_leader);
    client.close()?;
    Ok(())
}

#[test]
#[serial]
fn a_message_not_safe_to_repeat_is_not_sent_again() -> Result<(), Box<dyn Error>> {
    let cluster = TestCluster::three_node_halting()?;
    let (_driver, mut client) = connect(&cluster)?;

    let result = exchange(
        &mut client,
        &[TestCluster::HALT_LEADER],
        REPLY_TIMEOUT,
        Unanswered::Fail,
        |_, _| Some(()),
    );

    assert!(
        matches!(result, Err(ClusterError::Disconnected { .. })),
        "{result:?}"
    );
    client.close()?;
    Ok(())
}
