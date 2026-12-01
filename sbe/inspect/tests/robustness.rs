//! T4 (no confident match in noise), T5 (every truncation is marked) and T7
//! (work is bounded, asserted on the walk counter, never on wall-clock time).

mod common;

use common::{TestResult, app_message_sample, catalogue, header, messages, samples, tiny_schema};
use ergo_sbe_inspect::{
    Catalogue, ENTRIES_PER_UNIT, Framing, Inspector, Limit, Limits, MatchClass, Reading, Value,
};

const NESTED: &str = r#"
<message name="Nest" id="1">
  <group name="outer" id="1" dimensionType="groupSizeEncoding">
    <group name="inner" id="2" dimensionType="groupSizeEncoding">
      <field name="b" id="3" type="uint8"/>
    </group>
  </group>
</message>"#;

#[test]
fn many_small_groups_pay_for_their_entries() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("nest", &tiny_schema("nest", 61, NESTED))?
        .build()?;
    // 1000 outer entries, each with 63 one-byte inner entries: no single
    // group reaches ENTRIES_PER_UNIT on its own.
    let mut bytes = header(0, 1, 61, 0);
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1000u16.to_le_bytes());
    for _ in 0..1000 {
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&63u16.to_le_bytes());
        bytes.extend_from_slice(&[7u8; 63]);
    }
    let mut inspector = Inspector::new(&catalogue).with_framing(Framing::Single);
    let reading = inspector.inspect(&bytes);
    assert!(
        matches!(&reading, Reading::Message(m) if m.class == MatchClass::Exact && m.is_complete())
    );
    let entries = 1000 + 1000 * 63;
    assert!(
        inspector.work().walks >= entries / ENTRIES_PER_UNIT,
        "walks: {}",
        inspector.work().walks
    );
    Ok(())
}

#[test]
fn a_long_text_check_is_charged_to_the_budget() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("ping", &tiny_schema("ping", 9, NESTED))?
        .build()?;
    let text = vec![b'a'; 1 << 20];
    let mut inspector = Inspector::new(&catalogue).with_framing(Framing::Single);
    let reading = inspector.inspect(&text);
    assert!(matches!(reading, Reading::Text(_)));
    // 1 MiB checked as text: one unit per 64 KiB.
    assert_eq!(inspector.work().walks, 16);
    Ok(())
}

/// A fixed-seed xorshift generator: the corpus is the same on every run.
struct Noise(u64);

impl Noise {
    const fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next().to_le_bytes()[0]).collect()
    }
}

#[test]
fn random_buffers_yield_no_exact_reading() -> TestResult {
    let catalogue = catalogue()?;
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    let mut walks = 0;
    for round in 0..1_500 {
        let len = usize::try_from(noise.next() % 300)?;
        let bytes = noise.bytes(len);
        let mut inspector = Inspector::new(&catalogue);
        let reading = inspector.inspect(&bytes);
        walks += inspector.work().walks;
        assert!(
            !messages(&reading)
                .iter()
                .any(|m| m.class == MatchClass::Exact),
            "round {round}: {}",
            reading.compact()
        );
    }
    // Not vacuous: the detector walked candidates on this noise.
    assert!(walks > 1_500, "walks: {walks}");
    Ok(())
}

#[test]
fn every_truncation_is_marked_truncated() -> TestResult {
    let catalogue = catalogue()?;
    for sample in samples()? {
        let mut unmarked = Vec::new();
        for cut in 0..sample.bytes.len() {
            let prefix = &sample.bytes[..cut];
            let reading = Inspector::new(&catalogue).inspect(prefix);
            let found = messages(&reading);
            if cut >= 12 && !found.iter().any(|m| m.class == MatchClass::Exact) {
                unmarked.push(format!("{cut}: {}", reading.compact()));
            }
            // No sample nests an Exact message, so any Exact message read
            // from a strict prefix is the cut one.
            for m in found {
                if m.class == MatchClass::Exact {
                    assert!(
                        m.truncated.is_some(),
                        "{} cut at {cut}: {}",
                        sample.name,
                        reading.compact()
                    );
                }
            }
            // Whatever it reads, nothing claims more bytes than it was given.
            for m in messages(&reading) {
                assert!(m.consumed <= cut, "{} cut at {cut}", sample.name);
            }
            // Nothing is dropped: a cut message's read bytes plus the bytes
            // kept after the cut are the whole prefix.
            if let Reading::Message(m) = &reading
                && m.truncated.is_some()
            {
                let kept = match m.trailing.as_deref() {
                    Some(Reading::Unknown(u)) => u.bytes.as_ref(),
                    None => &[][..],
                    Some(other) => {
                        return Err(format!("cut at {cut}: trailing {}", other.compact()).into());
                    }
                };
                assert_eq!(kept, &prefix[m.consumed..], "{} cut at {cut}", sample.name);
            }
        }
        // Not vacuous: every cut past the longest header (12 bytes) is read
        // as the cut message.
        assert!(
            unmarked.is_empty(),
            "{}: cuts not read as the message:\n{}",
            sample.name,
            unmarked.join("\n")
        );
    }
    Ok(())
}

const EMPTY_ENTRIES: &str = r#"
<message name="Hollow" id="1">
  <group name="nothing" id="1" dimensionType="groupSizeEncoding"></group>
  <group name="wide" id="2" dimensionType="wideGroup"></group>
</message>"#;

#[test]
fn zero_byte_entries_with_a_maximal_count_are_walked_once() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("hollow", &tiny_schema("hollow", 60, EMPTY_ENTRIES))?
        .build()?;
    let mut bytes = header(0, 1, 60, 0);
    bytes.extend_from_slice(&0u16.to_le_bytes()); // blockLength
    bytes.extend_from_slice(&u16::MAX.to_le_bytes()); // numInGroup
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    let mut inspector = Inspector::new(&catalogue);
    let reading = inspector.inspect(&bytes);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    assert!(m.is_complete());
    for (name, count) in [
        ("nothing", u64::from(u16::MAX)),
        ("wide", u64::from(u32::MAX)),
    ] {
        let Some(Value::Group(g)) = common::value(&m.fields, name) else {
            return Err(format!("{name} is not a group").into());
        };
        assert_eq!((g.count, g.repeated, g.entries.len()), (count, true, 1));
    }
    assert!(
        inspector.work().walks <= 4,
        "walks: {}",
        inspector.work().walks
    );
    assert!(reading.pretty().to_string().len() < 4_096);
    Ok(())
}

#[test]
fn a_var_data_nest_bomb_stops_at_the_depth_limit() -> TestResult {
    let catalogue = catalogue()?;
    let mut bytes = common::car_sample()?.bytes;
    for _ in 0..40 {
        bytes = app_message_sample(&bytes)?.bytes;
    }
    let mut inspector = Inspector::new(&catalogue);
    let reading = inspector.inspect(&bytes);
    let depth = messages(&reading).len();
    assert_eq!(depth, Limits::default().max_depth + 1);
    assert!(inspector.work().limits_hit.contains(&Limit::Depth));
    assert!(inspector.work().walks <= Limits::default().max_walks);
    Ok(())
}

#[test]
fn the_work_budget_caps_walks_whatever_the_input() -> TestResult {
    let catalogue = catalogue()?;
    let limits = Limits {
        max_walks: 25,
        ..Limits::default()
    };
    let mut noise = Noise(7);
    let mut payload = noise.bytes(4_000);
    // Plant headers so header-based candidates and scans keep finding work.
    for chunk in payload.chunks_mut(40) {
        if let Some(h) = chunk.get_mut(..8) {
            h.copy_from_slice(&header(8, 1, 1, 1));
        }
    }
    let mut inspector = Inspector::new(&catalogue).with_limits(limits);
    let _ = inspector.inspect(&payload);
    assert!(
        inspector.work().walks <= 25,
        "walks: {}",
        inspector.work().walks
    );
    assert!(inspector.work().limits_hit.contains(&Limit::Work));
    Ok(())
}

#[test]
fn input_over_the_size_limit_is_unknown() -> TestResult {
    let catalogue = catalogue()?;
    let limits = Limits {
        max_input: 16,
        ..Limits::default()
    };
    let mut inspector = Inspector::new(&catalogue).with_limits(limits);
    let reading = inspector.inspect(&[1u8; 17]);
    assert!(
        matches!(&reading, Reading::Unknown(u) if u.limit == Some(Limit::InputSize) && u.bytes.len() == 17)
    );
    assert_eq!(inspector.work().walks, 0);
    Ok(())
}
