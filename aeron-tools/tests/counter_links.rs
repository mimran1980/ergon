//! What a counter links to (`links`): its owning client, the stream, channel,
//! recording, archive or cluster it belongs to, and the counters beside it,
//! on hand-built counter tables with synthetic keys.

mod common;

use common::{TestResult, healthy, position};
use ergo_aeron_tools::links::{Link, Target, ids_of, related};
use ergo_aeron_tools::snapshot::CounterDetail;
use ergo_aeron_tools::{Counter, Snapshot};

/// A read with no counters at all, so a test may use any counter id.
fn bare(taken_ms: i64) -> Snapshot {
    let mut s = healthy(taken_ms);
    s.counters.clear();
    s
}

fn counter(id: i32, type_id: i32, value: i64, label: &str) -> Counter {
    Counter {
        id,
        type_id,
        value,
        label: label.into(),
        stream: None,
    }
}

/// Attach a counter's key, registration id and owner id, as the reader does.
fn detail(s: &mut Snapshot, id: i32, key: Vec<u8>, registration_id: i64, owner_id: i64) {
    s.details.insert(
        id,
        CounterDetail {
            key,
            registration_id,
            owner_id,
        },
    );
}

const fn le64(v: i64) -> [u8; 8] {
    v.to_le_bytes()
}

const fn le32(v: i32) -> [u8; 4] {
    v.to_le_bytes()
}

/// `HeartbeatTimestamp`'s key.
fn heartbeat_key(client: i64) -> Vec<u8> {
    le64(client).to_vec()
}

/// `StreamCounter`'s key.
fn stream_key(reg: i64, session: i32, stream: i32, channel: &str) -> Vec<u8> {
    let mut k = le64(reg).to_vec();
    k.extend(le32(session));
    k.extend(le32(stream));
    k.extend(le32(i32::try_from(channel.len()).unwrap_or(0)));
    k.extend(channel.as_bytes());
    k
}

/// `ChannelEndpointStatus`'s key.
fn channel_key(channel: &str) -> Vec<u8> {
    let mut k = le32(i32::try_from(channel.len()).unwrap_or(0)).to_vec();
    k.extend(channel.as_bytes());
    k
}

/// `RecordingPos`'s key.
fn recording_key(recording: i64, session: i32, source: &str, archive: i64) -> Vec<u8> {
    let mut k = le64(recording).to_vec();
    k.extend(le32(session));
    k.extend(le32(i32::try_from(source.len()).unwrap_or(0)));
    k.extend(source.as_bytes());
    k.extend(le64(archive));
    k
}

fn heartbeat(s: &mut Snapshot, id: i32, client: i64, last_ms: i64) {
    s.counters.push(counter(
        id,
        11,
        last_ms,
        &format!("client-heartbeat: id={client}"),
    ));
    detail(s, id, heartbeat_key(client), client, -1);
}

fn owned_by(s: &mut Snapshot, id: i32, owner: i64) {
    let reg = s
        .counters
        .iter()
        .find(|c| c.id == id)
        .and_then(|c| c.stream.as_ref().map(|k| k.registration_id))
        .unwrap_or(0);
    detail(s, id, Vec::new(), reg, owner);
}

fn find<'a>(links: &'a [Link], label: &str) -> Vec<&'a Link> {
    links.iter().filter(|l| l.label == label).collect()
}

fn text(links: &[Link]) -> String {
    links
        .iter()
        .map(|l| format!("{}: {}", l.label, l.text))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_counter_links_to_its_owning_client() {
    let mut s = healthy(10_000);
    s.counters
        .push(position(50, 12, 5, (77, 1001), "aeron:ipc", 4096));
    owned_by(&mut s, 50, 4711);
    heartbeat(&mut s, 60, 4711, 9_988);
    let links = related(&s, 50);
    let owner = find(&links, "owner");
    assert_eq!(owner.len(), 1, "{}", text(&links));
    assert_eq!(owner[0].target, Some(Target::Counter(60)));
    assert!(owner[0].text.contains("client 4711"), "{}", owner[0].text);
    // 10_000 - 9_988: the heartbeat's age is read against the read's time.
    assert!(owner[0].text.contains("12 ms"), "{}", owner[0].text);
}

/// The client appends its name to its heartbeat's label (Aeron's client
/// conductor: ` name=NAME version=V commit=C`): the owner link, the owned
/// list and the Counters list show it, so the filter finds a client's
/// counters by name.
#[test]
fn a_named_client_is_shown_by_its_name() {
    let mut s = healthy(10_000);
    s.counters
        .push(position(50, 12, 5, (77, 1001), "aeron:ipc", 4096));
    owned_by(&mut s, 50, 4711);
    s.counters.push(counter(
        60,
        11,
        9_988,
        "client-heartbeat: id=4711 name=md gateway version=1.54.3 commit=abc",
    ));
    detail(&mut s, 60, heartbeat_key(4711), 4711, -1);
    assert_eq!(
        ergo_aeron_tools::links::client_name(&s.counters[s.counters.len() - 1].label),
        Some("md gateway")
    );
    let owner = related(&s, 50);
    let owner = find(&owner, "owner");
    assert!(
        owner[0]
            .text
            .starts_with("client 4711 (md gateway), last heartbeat"),
        "{}",
        owner[0].text
    );
    let owns = related(&s, 60);
    let owns = find(&owns, "owns");
    assert!(owns[0].text.ends_with("(md gateway)"), "{}", owns[0].text);
    let t = ergo_aeron_tools::table(
        ergo_aeron_tools::Tab::Counters,
        ergo_aeron_tools::Source {
            now: &s,
            previous: None,
            mark: None,
        },
    );
    // The context, then the counter's own label, whole. A missing row or
    // counter is a failure, not two `None`s that are equal.
    let row = t.rows.iter().find(|r| r[0] == "50");
    let label = s.counters.iter().find(|c| c.id == 50).map(|c| &c.label);
    let (Some(row), Some(label)) = (row, label) else {
        assert!(row.is_some() && label.is_some(), "{:?}", t.rows);
        return;
    };
    assert_eq!(
        row[5],
        format!("stream 1001/77 by 4711 md gateway | {label}"),
        "{:?}",
        t.rows
    );
    // A client with no name keeps its id only; a label cut before the
    // version keeps what is there.
    assert_eq!(
        ergo_aeron_tools::links::client_name("client-heartbeat: id=1"),
        None
    );
    assert_eq!(
        ergo_aeron_tools::links::client_name("client-heartbeat: id=1 name= version=1"),
        None
    );
    assert_eq!(
        ergo_aeron_tools::links::client_name("client-heartbeat: id=1 name=cut"),
        Some("cut")
    );
}

#[test]
fn an_owner_that_no_longer_exists_is_shown_as_gone_not_as_an_error() {
    let mut s = healthy(10_000);
    s.counters
        .push(position(50, 12, 5, (77, 1001), "aeron:ipc", 4096));
    owned_by(&mut s, 50, 999);
    let links = related(&s, 50);
    let owner = find(&links, "owner");
    assert_eq!(owner.len(), 1);
    assert_eq!(owner[0].target, None);
    assert!(owner[0].text.contains("client 999"), "{}", owner[0].text);
    assert!(owner[0].text.contains("no longer"), "{}", owner[0].text);
}

#[test]
fn a_system_counter_has_no_owner() {
    let s = healthy(10_000);
    // Every system counter's owner id is -1 (no owner), and so is a read
    // that carries no owner at all.
    assert_eq!(find(&related(&s, 14), "owner").len(), 0);
}

#[test]
fn a_client_heartbeat_lists_what_the_client_owns() {
    let mut s = healthy(10_000);
    heartbeat(&mut s, 60, 4711, 9_990);
    heartbeat(&mut s, 61, 5000, 9_990);
    for id in 70..80 {
        s.counters.push(position(
            id,
            4,
            100 + i64::from(id),
            (id, 1001),
            "aeron:ipc",
            1,
        ));
        owned_by(&mut s, id, 4711);
    }
    s.counters
        .push(position(90, 4, 9, (90, 2002), "aeron:ipc", 1));
    owned_by(&mut s, 90, 5000);
    let links = related(&s, 60);
    let owns = find(&links, "owns");
    // Eight are listed, the rest counted.
    assert_eq!(owns.len(), 8, "{}", text(&links));
    assert!(
        owns.iter()
            .all(|l| matches!(l.target, Some(Target::Counter(70..=79))))
    );
    let more = find(&links, "owns more");
    assert_eq!(more.len(), 1);
    assert!(more[0].text.contains('2'), "{}", more[0].text);
    // The other client's counter is not listed.
    assert!(!owns.iter().any(|l| l.target == Some(Target::Counter(90))));
}

#[test]
fn an_ipc_stream_shows_its_siblings_lags_and_two_clients() -> TestResult {
    let mut s = healthy(10_000);
    let ipc = (77, 1001);
    s.counters.extend([
        position(50, 1, 5, ipc, "aeron:ipc", 98_304),
        position(51, 12, 5, ipc, "aeron:ipc", 97_920),
        position(52, 4, 7, ipc, "aeron:ipc", 65_536),
        position(53, 4, 9, ipc, "aeron:ipc", 97_920),
    ]);
    owned_by(&mut s, 50, 4711);
    owned_by(&mut s, 51, 4711);
    owned_by(&mut s, 52, 4711);
    owned_by(&mut s, 53, 4712);
    heartbeat(&mut s, 60, 4711, 9_990);
    heartbeat(&mut s, 61, 4712, 9_990);

    let links = related(&s, 52);
    // The stream row.
    let stream = find(&links, "stream");
    assert_eq!(
        stream[0].target,
        Some(Target::Stream {
            stream_id: 1001,
            session_id: 77,
            ipc: true,
            channel: Some("aeron:ipc".into())
        })
    );
    // Its siblings, each a jump to its own counter, including the other
    // client's subscriber with that client named.
    let siblings = find(&links, "sibling");
    let targets: Vec<_> = siblings.iter().filter_map(|l| l.target.clone()).collect();
    assert_eq!(
        targets,
        vec![
            Target::Counter(50),
            Target::Counter(51),
            Target::Counter(53)
        ]
    );
    let other = siblings
        .iter()
        .find(|l| l.target == Some(Target::Counter(53)))
        .ok_or("no sibling 53")?;
    assert!(other.text.contains("sub-pos"), "{}", other.text);
    assert!(other.text.contains("client 4712"), "{}", other.text);
    // Lags: headroom, and each subscriber behind the publisher.
    let lags = text(&find(&links, "lag").into_iter().cloned().collect::<Vec<_>>());
    assert!(lags.contains("384"), "headroom pub-lmt - pub-pos:\n{lags}");
    assert!(lags.contains("32384"), "pub-pos - sub-pos(52):\n{lags}");
    assert!(lags.contains("0 bytes"), "sub-pos(53) is level:\n{lags}");
    Ok(())
}

#[test]
fn a_network_stream_shows_sender_and_receiver_gaps() {
    let mut s = healthy(10_000);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    let udp = (5, 2002);
    s.counters.extend([
        position(60, 1, 11, udp, ch, 1_179_648),
        position(61, 12, 11, udp, ch, 1_048_576),
        position(62, 2, 11, udp, ch, 1_046_528),
        position(63, 9, 11, udp, ch, 1_114_112),
        position(64, 3, 12, udp, ch, 2_000_000),
        position(65, 5, 12, udp, ch, 1_900_000),
        position(66, 4, 13, udp, ch, 1_800_000),
    ]);
    let links = related(&s, 66);
    let lags = text(&links);
    // pub-pos - snd-pos = 2048; snd-lmt - snd-pos = 67584; hwm - rcv-pos =
    // 100000; hwm - sub-pos = 200000 (a network subscriber follows the
    // receiver's high-water mark).
    for want in ["2048", "67584", "100000", "200000"] {
        assert!(lags.contains(want), "{want} missing:\n{lags}");
    }
    let stream = find(&links, "stream");
    assert!(matches!(
        stream[0].target,
        Some(Target::Stream { ipc: false, .. })
    ));
}

#[test]
fn a_counter_the_stream_tab_does_not_decode_still_links_to_its_stream() {
    // snd-bpe (type 13) has a stream key but the read keeps no `stream` for
    // it: its ids come from the key bytes.
    let mut s = bare(10_000);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    s.counters
        .push(position(60, 12, 11, (5, 2002), ch, 1_048_576));
    s.counters.push(counter(61, 13, 3, "snd-bpe: 11 5 2002"));
    detail(&mut s, 61, stream_key(11, 5, 2002, ch), 11, 4711);
    let links = related(&s, 61);
    assert_eq!(
        find(&links, "stream")[0].target,
        Some(Target::Stream {
            stream_id: 2002,
            session_id: 5,
            ipc: false,
            channel: Some("aeron:udp?endpoint=10.0.0.1:40123".into())
        })
    );
    assert_eq!(find(&links, "sibling")[0].target, Some(Target::Counter(60)));
    // And the other way: the publisher position lists snd-bpe as a sibling.
    assert!(
        find(&related(&s, 60), "sibling")
            .iter()
            .any(|l| l.target == Some(Target::Counter(61)))
    );
}

#[test]
fn a_position_counter_links_its_channel_status_and_back() -> TestResult {
    let mut s = bare(10_000);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    s.counters.push(position(60, 12, 11, (5, 2002), ch, 1));
    s.counters
        .push(counter(8, 6, 1, &format!("snd-channel: {ch}")));
    detail(&mut s, 8, channel_key(ch), 11, -1);
    // The bound local address, keyed by the channel status counter's id.
    let mut sock = le32(8).to_vec();
    let addr = "10.0.0.1:40123";
    sock.extend(le32(i32::try_from(addr.len())?));
    sock.extend(addr.as_bytes());
    s.counters
        .push(counter(9, 14, 1, "snd-local-sockaddr: 8 10.0.0.1:40123"));
    detail(&mut s, 9, sock, 11, -1);

    let from_stream = related(&s, 60);
    let status = find(&from_stream, "channel status");
    assert_eq!(status[0].target, Some(Target::Counter(8)));
    assert!(status[0].text.contains("ACTIVE"), "{}", status[0].text);

    let from_status = related(&s, 8);
    let streams = find(&from_status, "stream");
    assert_eq!(streams.len(), 1, "{}", text(&from_status));
    assert!(matches!(
        streams[0].target,
        Some(Target::Stream {
            stream_id: 2002,
            ..
        })
    ));
    let local = find(&from_status, "local address");
    assert!(
        local[0].text.contains("10.0.0.1:40123"),
        "{}",
        local[0].text
    );

    let from_local = related(&s, 9);
    assert_eq!(
        find(&from_local, "channel status")[0].target,
        Some(Target::Counter(8))
    );
    Ok(())
}

#[test]
fn a_recording_position_links_recording_stream_and_archive() {
    let mut s = healthy(10_000);
    s.counters
        .push(position(100, 12, 5, (55, 1001), "aeron:ipc", 8192));
    s.counters.push(counter(
        101,
        100,
        6144,
        "rec-pos: 3 55 1001 aeron:ipc - archiveId=42",
    ));
    detail(&mut s, 101, recording_key(3, 55, "ipc", 42), 0, 4711);
    s.counters
        .push(counter(102, 101, 0, "Archive Errors - archiveId=42"));
    detail(&mut s, 102, le64(42).to_vec(), 0, 4711);
    s.counters.push(counter(
        103,
        102,
        1,
        "Archive Control Sessions - archiveId=42",
    ));
    detail(&mut s, 103, le64(42).to_vec(), 0, 4711);
    s.counters
        .push(counter(104, 101, 0, "Archive Errors - archiveId=43"));
    detail(&mut s, 104, le64(43).to_vec(), 0, 4800);

    let links = related(&s, 101);
    assert_eq!(
        find(&links, "recording")[0].target,
        Some(Target::Recording(3))
    );
    assert_eq!(
        find(&links, "recorded stream")[0].target,
        Some(Target::Stream {
            stream_id: 1001,
            session_id: 55,
            ipc: true,
            channel: Some("aeron:ipc".into())
        })
    );
    let archive: Vec<_> = find(&links, "archive")
        .iter()
        .filter_map(|l| l.target.clone())
        .collect();
    // Archive 42's other counters, not archive 43's.
    assert_eq!(archive, vec![Target::Counter(102), Target::Counter(103)]);
    assert!(
        text(&links).contains("2048"),
        "the lag to the stream:\n{}",
        text(&links)
    );

    // From the recorded stream back to its recording.
    let back = related(&s, 100);
    let rec = find(&back, "recorded by");
    assert_eq!(rec[0].target, Some(Target::Counter(101)));
    assert!(rec[0].text.contains("recording 3"), "{}", rec[0].text);

    // An archive counter lists the recordings in progress.
    let from_archive = related(&s, 102);
    assert!(
        find(&from_archive, "archive")
            .iter()
            .any(|l| l.target == Some(Target::Counter(101)))
    );
}

#[test]
fn a_recording_position_links_the_stream_on_its_own_channel() {
    // Two publications share a session id and a stream id on different
    // channels: the IPC one at 100000 and the UDP one at 10000. Each
    // recording links to the stream its own label names, and each stream
    // links back to its own recording.
    let mut s = bare(10_000);
    s.counters
        .push(position(100, 12, 7, (55, 1001), "aeron:ipc", 100_000));
    s.counters.push(position(
        101,
        12,
        8,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20121",
        10_000,
    ));
    s.counters.push(counter(
        102,
        100,
        90_000,
        "rec-pos: 3 55 1001 aeron:ipc - archiveId=42",
    ));
    s.counters.push(counter(
        103,
        100,
        9_000,
        "rec-pos: 4 55 1001 aeron:udp?endpoint=localhost:20121 - archiveId=42",
    ));

    let ipc = related(&s, 102);
    assert_eq!(
        find(&ipc, "recorded stream")[0].target,
        Some(Target::Stream {
            stream_id: 1001,
            session_id: 55,
            ipc: true,
            channel: Some("aeron:ipc".into())
        }),
        "{}",
        text(&ipc)
    );
    let udp = related(&s, 103);
    assert_eq!(
        find(&udp, "recorded stream")[0].target,
        Some(Target::Stream {
            stream_id: 1001,
            session_id: 55,
            ipc: false,
            channel: Some("aeron:udp?endpoint=localhost:20121".into())
        }),
        "{}",
        text(&udp)
    );
    // And each stream links back to its own recording, not to the other's.
    assert_eq!(
        find(&related(&s, 100), "recorded by")[0].target,
        Some(Target::Counter(102))
    );
    assert_eq!(
        find(&related(&s, 101), "recorded by")[0].target,
        Some(Target::Counter(103))
    );
}

#[test]
fn a_recording_position_that_could_name_two_streams_links_to_neither() {
    // The label's channel is cut short and names two of the driver's
    // streams: the link says the stream cannot be told, and jumps nowhere.
    let mut s = bare(10_000);
    s.counters.push(position(
        100,
        12,
        7,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20121",
        10_000,
    ));
    s.counters.push(position(
        101,
        12,
        8,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20122",
        20_000,
    ));
    s.counters.push(counter(
        102,
        100,
        9_000,
        "rec-pos: 3 55 1001 aeron:udp?endpoint=localhost:2012",
    ));
    let links = related(&s, 102);
    let recorded = find(&links, "recorded stream");
    assert_eq!(recorded.len(), 1, "{}", text(&links));
    assert_eq!(recorded[0].target, None);
    assert!(
        recorded[0].text.contains("more than one stream"),
        "{}",
        recorded[0].text
    );
}

#[test]
fn a_cluster_counter_links_the_members_counters_and_snapshot_recordings() {
    let mut s = bare(10_000);
    let cluster = |id: i32, type_id: i32, value: i64, label: &str, s: &mut Snapshot| {
        s.counters.push(counter(id, type_id, value, label));
        detail(s, id, le32(7).to_vec(), 0, 4711);
    };
    cluster(40, 200, 1, "Consensus Module state - clusterId=7", &mut s);
    cluster(41, 201, 2, "Cluster node role - clusterId=7", &mut s);
    cluster(42, 203, 5000, "Cluster commit-pos: - clusterId=7", &mut s);
    cluster(43, 207, 17, "Cluster election state - clusterId=7", &mut s);
    cluster(
        44,
        239,
        3,
        "Cluster leadership term id - clusterId=7",
        &mut s,
    );
    // Another cluster's counter is not related.
    s.counters
        .push(counter(45, 201, 0, "Cluster node role - clusterId=8"));
    detail(&mut s, 45, le32(8).to_vec(), 0, 4711);
    // The recovery state names each service's snapshot recording.
    let mut key = le64(3).to_vec();
    key.extend(le64(4096));
    key.extend(le64(1_000));
    key.extend(le32(7));
    key.extend(le32(2));
    key.extend(le64(21));
    key.extend(le64(22));
    s.counters
        .push(counter(46, 204, 0, "Cluster recovery: leadershipTermId=3"));
    detail(&mut s, 46, key, 0, 4711);

    let links = related(&s, 42);
    let summary = text(
        &find(&links, "cluster")
            .into_iter()
            .cloned()
            .collect::<Vec<_>>(),
    );
    assert!(summary.contains("cluster 7"), "{summary}");
    assert!(summary.contains("LEADER"), "role decoded:\n{summary}");
    assert!(
        summary.contains("CLOSED"),
        "election state decoded:\n{summary}"
    );
    let members: Vec<_> = find(&links, "cluster counter")
        .iter()
        .filter_map(|l| l.target.clone())
        .collect();
    assert!(members.contains(&Target::Counter(41)));
    assert!(!members.contains(&Target::Counter(45)));
    assert!(!members.contains(&Target::Counter(42)), "not itself");

    let recovery = related(&s, 46);
    let recordings: Vec<_> = find(&recovery, "snapshot recording")
        .iter()
        .filter_map(|l| l.target.clone())
        .collect();
    assert_eq!(
        recordings,
        vec![Target::Recording(21), Target::Recording(22)]
    );
}

#[test]
fn the_ids_a_counter_carries_are_all_listed() {
    let mut s = healthy(10_000);
    s.counters
        .push(position(50, 4, 5, (77, 1001), "aeron:udp?endpoint=a:1", 1));
    owned_by(&mut s, 50, 4711);
    let ids = ids_of(&s, 50);
    assert_eq!(ids.owner_id, Some(4711));
    assert_eq!(ids.registration_id, Some(5));
    assert_eq!(ids.session_id, Some(77));
    assert_eq!(ids.stream_id, Some(1001));
    assert_eq!(ids.channel.as_deref(), Some("aeron:udp?endpoint=a:1"));
    let shown = ids.pairs();
    assert!(
        shown
            .iter()
            .any(|(k, v)| k == "owner id (client)" && v == "4711")
    );
}

#[test]
fn a_counter_nothing_links_to_gives_no_links_and_no_error() {
    let mut s = healthy(10_000);
    // A newer type id with a key this tool cannot read, and a key cut short.
    s.counters.push(counter(70, 9999, 1, "new thing"));
    detail(&mut s, 70, vec![1, 2, 3], 0, -1);
    s.counters.push(counter(71, 100, 1, "rec-pos: x"));
    detail(&mut s, 71, vec![1, 2, 3], 0, -1);
    s.counters.push(counter(72, 241, 1, "cluster-session: "));
    detail(&mut s, 72, vec![9], 0, -1);
    assert_eq!(related(&s, 70), Vec::new());
    assert!(!related(&s, 71).iter().any(|l| l.label == "recording"));
    assert_eq!(related(&s, 72), Vec::new());
    // An id that is not in the read.
    assert_eq!(related(&s, 12_345), Vec::new());
}
