//! Aeron Cluster client tutorial: connect, send and wait for the answers, close.
//!
//! Starts a one-node Java cluster whose service echoes each message, connects
//! the Rust client to it and checks that every message comes back. The client
//! loop is [`exchange`] in `lib.rs`: it polls, keeps the session alive, offers
//! a refused message again and follows the cluster to a new leader.
//!
//! ```sh
//! just fetch-aeron-jars
//! cargo run --manifest-path samples/cluster-tutorial/Cargo.toml
//! ```

use cluster_tutorial::{REPLY_TIMEOUT, Unanswered, exchange};
use ergo_aeron_cluster::{SessionBuilder, SessionState};
use ergo_aeron_cluster_test_harness::TestCluster;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Connect. Yours is already running: use its ingress channel, and an egress channel
    // on this host. The media driver here is the test node's. In production
    // run your own, because a leader that dies takes its driver with it.
    let cluster = TestCluster::single_node()?;
    let mut client = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel(&cluster.egress_channel)?
        .connect(&cluster.aeron_dir().to_string_lossy())?;
    println!(
        "connected: session={} term={} leader={}",
        client.cluster_session_id(),
        client.leadership_term_id(),
        client.leader_member_id(),
    );

    // 2. Send, and poll until every message is answered.
    let messages: [&[u8]; 3] = [b"hello", b"world", b"aeron-cluster-rust"];
    // An echo does no harm twice, so an unanswered message may be sent again.
    let echoes = exchange(
        &mut client,
        &messages,
        REPLY_TIMEOUT,
        Unanswered::SendAgain,
        |n, payload| {
            (payload == messages[n]).then(|| String::from_utf8_lossy(payload).into_owned())
        },
    )?;
    println!("echoed: {echoes:?}");

    // 3. Close.
    client.close()?;
    assert_eq!(client.state(), SessionState::Closed);
    println!("tutorial complete: session closed");
    Ok(())
}
