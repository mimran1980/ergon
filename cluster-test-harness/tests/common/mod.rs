//! Shared helpers for the own-driver UDP cluster integration tests.
//!
//! Each lifecycle test (failover, quorum loss, restart) connects a
//! high-level `AeronCluster` client to a Java cluster over the client's
//! OWN embedded media driver + UDP transport, then drives it through
//! `poll`. These helpers factor that shared scaffolding out.

use ergo_aeron::{Aeron, AeronContext, cformat};
use std::error::Error;
use std::time::{Duration, Instant};

use ergo_aeron_cluster::cluster_codec_types::{
    EventCode, SessionConnectRequestEncoder, SessionConnectRequestFixedFields, SessionEventDecoder,
};
use ergo_aeron_cluster::egress::EgressListener;
use ergo_aeron_cluster::{AeronCluster, SessionBuilder};
use ergo_aeron_cluster_test_harness::TestCluster;

/// Send a raw connect request with `credentials` to `cluster` and return the
/// code of its `SessionEvent`. A poll error, a closed client or silence fails:
/// none of those is a connection.
#[allow(
    dead_code,
    reason = "not every test binary that shares these helpers uses it"
)]
pub fn connect_and_send(
    cluster: &TestCluster,
    credentials: &[u8],
) -> Result<EventCode, Box<dyn Error>> {
    let dir_cstr = cformat!("{}", cluster.aeron_dir().display());
    let ctx = AeronContext::new()?;
    ctx.set_dir(&dir_cstr)?;
    let aeron = Aeron::new(&ctx)?;
    aeron.start()?;

    let ing = cformat!("{}", cluster.ingress_channel);
    let egr = cformat!("{}", cluster.egress_channel);
    let egress = aeron.add_subscription(&egr, 102, Duration::from_secs(5))?;
    let ingress = aeron.add_publication(&ing, 101, Duration::from_secs(5))?;

    let mut buf = [0u8; 512];
    let complete = SessionConnectRequestEncoder::wrap_and_apply_header(&mut buf, 0)
        .fixed(&SessionConnectRequestFixedFields {
            correlation_id: 1,
            response_stream_id: 102,
            version: Some(0),
        })
        .response_channel(cluster.egress_channel.as_bytes())?
        .encoded_credentials(credentials)?
        .client_info(b"")?;
    let request = complete.as_bytes_with_header();

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut sent = false;
    loop {
        aeron.check_open()?;
        // Refused until the cluster's ingress is connected.
        if !sent {
            sent = ingress.offer(request).is_ok();
        }
        let mut answer = None;
        egress.poll_fragments(
            |data, _| {
                if let Ok(event) = SessionEventDecoder::decode(data, 0)
                    && event.correlation_id() == 1
                {
                    answer = Some(event.code());
                }
            },
            10,
        )?;
        if let Some(code) = answer {
            return Ok(code);
        }
        if Instant::now() >= deadline {
            return Err(format!("no answer to the connect request (sent={sent})").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The client's own embedded C media driver, held alive for the test.
/// Dropping this stops the driver.
pub struct OwnDriver {
    pub dir: String,
    _guard: ergo_aeron::EmbeddedMediaDriver,
}

/// Launch the client's own driver in a fresh temp dir tagged `tag`.
pub fn launch_own_driver(tag: &str) -> Result<OwnDriver, Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("{tag}-{pid}", pid = std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let dir_cstr = cformat!("{}", dir.display());
    let dc = ergo_aeron::AeronDriverContext::new()?;
    dc.set_dir(&dir_cstr)?;
    dc.set_dir_delete_on_shutdown(true)?;
    dc.set_dir_delete_on_start(true)?;
    let guard = ergo_aeron::AeronDriver::launch_embedded(dc)?;
    Ok(OwnDriver {
        dir: dir
            .to_str()
            .ok_or("aeron dir is not valid UTF-8")?
            .to_string(),
        _guard: guard,
    })
}

/// Connect a high-level client to the cluster over own-driver UDP. The
/// egress port is the client's own UDP endpoint (the cluster sends
/// `SessionEvent` / echoes / `NewLeaderEvent` here).
///
/// Egress URI is `aeron:udp?endpoint=localhost:{port}`.
pub fn connect_own_driver(
    cluster_ingress: &str,
    egress_port: u16,
    aeron_dir: &str,
) -> Result<AeronCluster, ergo_aeron_cluster::ClusterError> {
    let egress_uri = format!("aeron:udp?endpoint=localhost:{egress_port}");
    let builder = SessionBuilder::default()
        .ingress_channel(cluster_ingress)?
        .egress_channel(egress_uri)?
        .ingress_stream_id(101)
        .egress_stream_id(102)
        .message_timeout(Duration::from_secs(10))?;
    AeronCluster::connect(&builder, aeron_dir)
}

/// Records echoed application payloads and flags the first `NewLeaderEvent`.
pub struct Capture {
    pub messages: Vec<Vec<u8>>,
    pub new_leader_member_id: Option<i32>,
}

impl Capture {
    pub const fn new() -> Self {
        Self {
            messages: Vec::new(),
            new_leader_member_id: None,
        }
    }
}

impl EgressListener for Capture {
    fn on_message(&mut self, _csid: i64, _ts: i64, buffer: &[u8]) {
        self.messages.push(buffer.to_vec());
    }
    fn on_new_leader(&mut self, _: i64, _: i64, leader_member_id: i32, _: &str) {
        if self.new_leader_member_id.is_none() {
            self.new_leader_member_id = Some(leader_member_id);
        }
    }
}

/// Offer `payload` and poll egress (with best-effort keep-alive) until the
/// cluster echoes it back. Errors on timeout, which is a real round-trip failure.
pub fn await_echo(
    client: &mut AeronCluster,
    listener: &mut Capture,
    payload: &[u8],
    timeout: Duration,
) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + timeout;
    client.offer(payload)?;
    loop {
        let _ = client.send_keep_alive();
        let _ = client.poll(listener, 10);
        if listener.messages.iter().any(|m| m.as_slice() == payload) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "no echo of {:?} within {:?} (got {} messages)",
                std::str::from_utf8(payload).unwrap_or("<bytes>"),
                timeout,
                listener.messages.len()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
