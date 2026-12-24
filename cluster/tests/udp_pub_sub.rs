#![allow(missing_docs)]
//! Verify the C embedded driver can create and use UDP publications.
//! This gates whether cross-driver communication is possible at all.

use ergo_aeron::cformat;
use serial_test::serial;
use std::time::Duration;

#[test]
#[serial]
fn test_udp_pub_sub_loopback_same_driver() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join("udp-loopback");
    let _ = std::fs::create_dir_all(&dir);
    let dir_cstr = cformat!("{}", dir.display());

    let dc = ergo_aeron::AeronDriverContext::new()?;
    dc.set_dir(&dir_cstr)?;
    dc.set_dir_delete_on_shutdown(true)?;
    dc.set_dir_delete_on_start(true)?;
    let _driver = ergo_aeron::AeronDriver::launch_embedded(dc)?;

    let ctx = ergo_aeron::AeronContext::new()?;
    ctx.set_dir(&dir_cstr)?;
    let a = ergo_aeron::Aeron::new(&ctx)?;
    a.start()?;

    let uri = c"aeron:udp?endpoint=localhost:19999";

    // Sub first, then pub. The subscription is held only so a receiver
    // exists on the channel for the publication to connect to.
    let _sub = a.add_subscription(uri, 77, Duration::from_secs(3))?;

    let p = a.add_publication(uri, 77, Duration::from_secs(3))?;

    // Try to send
    let mut sent = false;
    for i in 0..20 {
        match p.offer(b"hello") {
            Ok(pos) => {
                eprintln!("offer {i}: OK pos={pos}");
                sent = true;
                break;
            }
            Err(e) => eprintln!("offer {i}: {e}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(sent, "UDP pub/sub loopback failed — offer never connected");

    Ok(())
}
