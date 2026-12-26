//! Demonstrates the poll-driven `async_connect()` and zero-copy
//! `try_claim()`, the two Java-parity features.
//!
//! `samples/cluster-tutorial` has the loop of a client that stays connected.
//!
//! ```bash
//! cargo run -p ergo-aeron-cluster-test-harness --example async_connect_demo
//! ```

use ergo_aeron::IdleStrategy;
use ergo_aeron_cluster::{AeronCluster, EgressListener, SessionBuilder, default_idle};
use ergo_aeron_cluster_test_harness::TestCluster;
use std::time::{Duration, Instant};

/// Less than the 10 s after which a cluster closes a session that sends
/// nothing, so this demo needs no keep-alives.
const ECHO_TIMEOUT: Duration = Duration::from_secs(5);

struct Echoes(usize);

impl EgressListener for Echoes {
    fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) {
        self.0 += 1;
        println!("  Echo: {:?}", String::from_utf8_lossy(payload));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== async_connect + try_claim demo ===\n");
    let cluster = TestCluster::single_node()?;
    let builder = SessionBuilder::default()
        .ingress_channel(&cluster.ingress_channel)?
        .egress_channel(&cluster.egress_channel)?;

    // 1. Poll-driven async connect
    println!("Step: async_connect (poll-driven)...");
    let mut connecting =
        AeronCluster::connect_async(builder, cluster.aeron_dir().to_string_lossy());
    let mut idle = default_idle();
    let mut polls = 0;
    // `poll` fails once the builder's message timeout has passed.
    while connecting.poll()? {
        polls += 1;
        idle.idle(0);
    }
    let mut client = connecting.finish()?;
    println!(
        "  Connected after {polls} polls: session={} term={}",
        client.cluster_session_id(),
        client.leadership_term_id()
    );

    // 2. Zero-copy try_claim publish
    println!("Step: try_claim (zero-copy)...");
    let payload = b"zero-copy hello";
    let mut claim = client.try_claim(payload.len())?;
    claim.payload_mut().copy_from_slice(payload);
    let position = claim.commit()?;
    println!("  Claimed + committed at position {position}");

    // 3. Poll egress for the echo
    let mut echoes = Echoes(0);
    let sent = Instant::now();
    while echoes.0 == 0 {
        if sent.elapsed() >= ECHO_TIMEOUT {
            return Err(format!("no echo within {ECHO_TIMEOUT:?}").into());
        }
        idle.idle(client.poll(&mut echoes, 10)?);
    }

    client.close()?;
    println!("\n=== Done: zero-copy round-trip verified ===");
    Ok(())
}
