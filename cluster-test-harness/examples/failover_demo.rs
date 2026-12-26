//! Live failover with the **own-driver-UDP** transport (Java model).
//!
//! The client runs its own embedded C media driver and reaches the
//! cluster over UDP with a separate egress port. Killing the leader
//! does NOT kill the client's driver, so `AeronCluster::poll` follows the
//! `NewLeaderEvent` to the new leader. `failover_own_driver` asserts the
//! same path; this prints it.
//!
//! ```bash
//! cargo run -p ergo-aeron-cluster-test-harness --example failover_demo
//! ```

use std::time::{Duration, Instant};

use ergo_aeron::{IdleStrategy, cformat};
use ergo_aeron_cluster::{
    AeronCluster, EgressListener, SessionBuilder, SessionState, default_idle,
};
use ergo_aeron_cluster_test_harness::TestCluster;

/// Prints each new leader.
struct Leaders;

impl EgressListener for Leaders {
    fn on_message(&mut self, _: i64, _: i64, _: &[u8]) {}

    fn on_new_leader(&mut self, _: i64, term: i64, leader_member_id: i32, endpoints: &str) {
        println!(
            "  <- NewLeaderEvent: term {term}, leader member {leader_member_id} ({endpoints})"
        );
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Live 3-node failover (own-driver UDP) ===\n");
    let mut cluster = TestCluster::three_node()?;

    // The client's own embedded driver.
    let client_dir = std::env::temp_dir().join(format!("fo-{pid}", pid = std::process::id()));
    std::fs::create_dir_all(&client_dir)?;
    let dc = ergo_aeron::AeronDriverContext::new()?;
    dc.set_dir(&cformat!("{}", client_dir.display()))?;
    dc.set_dir_delete_on_shutdown(true)?;
    dc.set_dir_delete_on_start(true)?;
    let _driver = ergo_aeron::AeronDriver::launch_embedded(dc)?;

    let builder = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel("aeron:udp?endpoint=localhost:19199")?
        .ingress_stream_id(101)
        .egress_stream_id(102)
        .message_timeout(Duration::from_secs(10))?;
    let mut client = AeronCluster::connect(&builder, &client_dir.to_string_lossy())?;
    let leader = client.leader_member_id();
    println!(
        "Connected: session {}, leader member {leader}",
        client.cluster_session_id()
    );

    println!("\nKilling the leader (node {leader})...");
    cluster.kill_node(usize::try_from(leader)?);

    let mut listener = Leaders;
    let mut idle = default_idle();
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        match client.keep_alive_if_due() {
            // Back pressure, or the dead leader: poll on.
            Err(error) if !error.is_retryable() => return Err(error.into()),
            _ => {}
        }
        let fragments = client.poll(&mut listener, 10)?;
        if client.state() == SessionState::Connected && client.leader_member_id() != leader {
            println!(
                "\n=== Result: failover handled, now on leader member {} ===",
                client.leader_member_id()
            );
            return Ok(());
        }
        idle.idle(fragments);
    }
    Err(format!("no new leader within 60s (state {:?})", client.state()).into())
}
