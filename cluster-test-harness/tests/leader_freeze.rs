#![allow(missing_docs)]
//! A leader lost at an awkward moment, against a real three-node cluster: one
//! that stops responding and comes back, as after a long GC pause, and one that
//! dies while a client connects. `failover_own_driver.rs` covers the plain loss
//! of a leader.

#[allow(dead_code, reason = "these tests record their own echoes")]
mod common;

use std::error::Error;
use std::process::Command;
use std::time::{Duration, Instant};

use ergo_aeron::{Aeron, AeronContext, AeronSubscription, cformat};
use ergo_aeron_cluster::cluster_codec_types::{AnyMessage, EventCode};
use ergo_aeron_cluster::egress::EgressListener;
use ergo_aeron_cluster::{ConnectStep, SessionBuilder, SessionState};
use ergo_aeron_cluster_test_harness::TestCluster;
use serial_test::serial;

use common::{connect_own_driver, launch_own_driver};

fn signal(cluster: &TestCluster, member: i32, signal: &str) -> Result<(), Box<dyn Error>> {
    let pid = cluster.processes[usize::try_from(member)?].id();
    let status = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill {signal} member {member}: {status}").into())
    }
}

/// Runs `step` about every millisecond until it says yes.
fn until(
    what: &str,
    mut step: impl FnMut() -> Result<bool, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !step()? {
        if Instant::now() >= deadline {
            return Err(format!("no {what} in 40 s").into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// The messages the cluster echoed, and the new leaders it announced.
#[derive(Default)]
struct Echoes(Vec<Vec<u8>>, Vec<i32>);

impl EgressListener for Echoes {
    fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) {
        self.0.push(payload.to_vec());
    }

    fn on_new_leader(&mut self, _: i64, _: i64, leader_member_id: i32, _: &str) {
        self.1.push(leader_member_id);
    }
}

/// Freezes the leader for longer than a publication stays connected without
/// hearing from its subscriber (5 s), but not for the 10 s after which the
/// followers elect another. The client cannot tell that leader from one that
/// was replaced meanwhile, so the session must send nothing more, and ends when
/// the cluster closes it, as Java's does.
///
/// The freeze takes 7 s because those are Aeron's default timeouts.
#[test]
#[serial]
fn a_leader_that_resumes_unannounced_gets_no_more_messages() -> Result<(), Box<dyn Error>> {
    let cluster = TestCluster::three_node()?;
    let driver = launch_own_driver("leader-freeze")?;
    let mut client = connect_own_driver(&cluster.ingress_channel, 19340, &driver.dir)?;
    let mut echoes = Echoes::default();
    client.offer(b"before")?;
    until("first echo", || {
        client.poll(&mut echoes, 10)?;
        Ok(!echoes.0.is_empty())
    })?;

    signal(&cluster, client.leader_member_id(), "-STOP")?;
    let frozen_at = Instant::now();
    let frozen = until("end of the freeze", || {
        let _ = client.offer(b"during");
        client.poll(&mut echoes, 10)?;
        Ok(frozen_at.elapsed() >= Duration::from_secs(7))
    });
    signal(&cluster, client.leader_member_id(), "-CONT")?;
    frozen?;
    assert_eq!(client.state(), SessionState::AwaitingNewLeader);

    until("end of the session", || {
        client.poll(&mut echoes, 10)?;
        assert_ne!(client.state(), SessionState::Connected);
        assert!(client.offer(b"after").is_err());
        Ok(client.state() == SessionState::Closed)
    })?;
    assert!(!echoes.0.iter().any(|echo| echo == b"after"));
    Ok(())
}

/// The next connect event on `egress`: its code and the member that sent it.
fn next_event(egress: &AeronSubscription) -> Result<(EventCode, i32), Box<dyn Error>> {
    let mut event = None;
    until("session event", || {
        egress.poll_fragments(
            |data, _| {
                if let Ok(AnyMessage::SessionEvent(decoder)) = AnyMessage::decode(data, 0) {
                    event = Some((decoder.code(), decoder.leader_member_id()));
                }
            },
            1,
        )?;
        Ok(event.is_some())
    })?;
    event.ok_or_else(|| "no session event".into())
}

/// The leader opens a session and dies before the client reads its OK. The next
/// leader knows the session from the log and sends another OK, which the client
/// can read first. The first message must reach that member, without a poll in
/// between, and the session must outlive the `NewLeaderEvent` that follows the
/// OK: the cluster ends a session once the ingress image of its first keep-alive
/// is gone, so that event must not replace the publication.
///
/// A second subscription sees each event before the connect reads it. The
/// connect goes through a follower, because a subscription starts each poll one
/// image further on: after the one poll that reads the REDIRECT, the next starts
/// at the second of the two leaders' images.
#[test]
#[serial]
fn a_connect_answered_by_the_next_leader_sends_to_it() -> Result<(), Box<dyn Error>> {
    let mut cluster = TestCluster::three_node()?;
    let driver = launch_own_driver("leader-lost-in-connect")?;
    let mut probe = connect_own_driver(&cluster.ingress_channel, 19340, &driver.dir)?;
    let dead = usize::try_from(probe.leader_member_id())?;
    probe.close()?;
    // `ClusterLauncher` gives each member 100 ports, the ingress at offset 2.
    let follower_ingress = usize::from(cluster.base_port) + (dead + 1) % 3 * 100 + 2;

    let ctx = AeronContext::new()?;
    ctx.set_dir(&cformat!("{}", driver.dir))?;
    let aeron = Aeron::new(&ctx)?;
    aeron.start()?;
    let egress = "aeron:udp?endpoint=localhost:19341";
    let watch = aeron.add_subscription(
        &cformat!("{egress}|rejoin=false"),
        102,
        Duration::from_secs(5),
    )?;
    let mut connecting = SessionBuilder::default()
        .ingress_channel(format!("aeron:udp?endpoint=localhost:{follower_ingress}"))?
        .egress_channel(egress)?
        .message_timeout(Duration::from_secs(60))?
        .aeron(aeron)
        .connect_async("");

    let old_leader = i32::try_from(dead)?;
    until("request to the follower", || {
        connecting.poll()?;
        Ok(connecting.step() == ConnectStep::PollResponse)
    })?;
    assert_eq!(next_event(&watch)?, (EventCode::REDIRECT, old_leader));
    until("REDIRECT", || {
        connecting.poll()?;
        Ok(connecting.step() == ConnectStep::SendConnect)
    })?;
    until("request to the leader", || {
        connecting.poll()?;
        Ok(connecting.step() == ConnectStep::PollResponse)
    })?;
    assert_eq!(next_event(&watch)?, (EventCode::OK, old_leader));
    cluster.kill_node(dead);
    let (code, leader) = next_event(&watch)?;
    assert_eq!(code, EventCode::OK);
    assert_ne!(leader, old_leader);
    until("end of the follower's image", || {
        Ok(watch.image_count()? == 2)
    })?;

    until("connect", || Ok(!connecting.poll()?))?;
    let mut client = connecting.finish()?;
    assert_eq!(
        client.leader_member_id(),
        leader,
        "the connect read the dead leader's OK"
    );
    assert_eq!(client.state(), SessionState::Connected);
    client.send_keep_alive()?;
    client.offer(b"first")?;
    let mut echoes = Echoes::default();
    until("echo of the first message", || {
        client.poll(&mut echoes, 10)?;
        Ok(echoes.0 == [b"first"])
    })?;

    // The image of a replaced publication is gone in about a second.
    let connected_at = Instant::now();
    until("end of the session's first 4 s", || {
        let _ = client.keep_alive_if_due();
        client.poll(&mut echoes, 10)?;
        assert_ne!(
            client.state(),
            SessionState::Closed,
            "after {:?}",
            connected_at.elapsed()
        );
        Ok(connected_at.elapsed() >= Duration::from_secs(4))
    })?;
    assert_eq!(echoes.1, [leader], "the leader announced itself once");
    client.offer(b"last")?;
    until("echo of the last message", || {
        client.poll(&mut echoes, 10)?;
        Ok(echoes.0.last().is_some_and(|echo| echo == b"last"))
    })?;
    client.close()?;
    Ok(())
}
