//! Correctness guards for direct body-offset and partial-read parity benchmarks.

use ergo_sbe_benchmarks::{
    ergo_car::CarDecoder,
    partial_read::{CarBody, TestMessage1Body, ergo_header, test_message1_fixture, tool_header},
    sbe_tool_car_body_decoder,
};

const BASELINE: &[u8] = include_bytes!("../benches/fixtures/car_example_baseline_data.sbe");

#[test]
fn direct_body_decoders_read_identical_values_after_the_header()
-> Result<(), Box<dyn std::error::Error>> {
    let ergon = CarDecoder::try_from(BASELINE)?;
    let block_length = u16::from_le_bytes(BASELINE[0..2].try_into()?);
    let version = u16::from_le_bytes(BASELINE[6..8].try_into()?);
    let sbe_tool = sbe_tool_car_body_decoder(BASELINE, 0, block_length, version);

    assert_eq!(ergon.serial_number(), 1234);
    assert_eq!(sbe_tool.serial_number(), 1234);
    assert_eq!(ergon.model_year(), 2013);
    assert_eq!(sbe_tool.model_year(), 2013);
    assert_eq!(ergon.some_numbers(), [1, 2, 3, 4]);
    assert_eq!(sbe_tool.some_numbers(), [1, 2, 3, 4]);
    assert_eq!(ergon.engine().capacity(), 2000);
    assert_eq!(sbe_tool.engine_decoder().capacity(), 2000);

    Ok(())
}

#[test]
fn partial_reads_match_on_header_and_fixed_block_prefixes() -> Result<(), Box<dyn std::error::Error>>
{
    // Distinct wire values catch mixups and reads of schema constants.
    let header = [0, 0, 0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a];
    assert_eq!(ergo_header(&header), (0x1234, 0x5678, 0x9abc));
    assert_eq!(tool_header(&header), ergo_header(&header));

    let car = CarBody::try_from(&BASELINE[..8 + 45])?;
    assert_eq!(car.ergo_fields(), (1234, 2013));
    assert_eq!(car.tool_fields(), car.ergo_fields());
    assert!(CarBody::try_from(&BASELINE[..8 + 44]).is_err());

    let grouped = test_message1_fixture()?;
    assert_test_message1_wire_parity(&grouped)?;
    let prefix = &grouped[..8 + 16];
    let grouped_body = TestMessage1Body::try_from(prefix)?;
    assert_eq!(grouped_body.ergo_fields(), 42);
    assert_eq!(grouped_body.tool_fields(), grouped_body.ergo_fields());
    assert!(TestMessage1Body::try_from(&prefix[..prefix.len() - 1]).is_err());
    Ok(())
}

fn assert_test_message1_wire_parity(frame: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    use sbe_tool_group_with_data::{
        Encoder, WriteBuf, message_header_codec,
        test_message_1_codec::{TestMessage1Encoder, encoder::EntriesEncoder},
    };

    let mut tool = vec![0; frame.len()];
    let mut header = TestMessage1Encoder::default()
        .wrap(
            WriteBuf::new(&mut tool),
            message_header_codec::ENCODED_LENGTH,
        )
        .header(0);
    let mut encoder = header.parent().map_err(|err| format!("{err:?}"))?;
    encoder.tag_1(42);
    let mut entries = encoder.entries_encoder(1, EntriesEncoder::default());
    assert_eq!(
        entries.advance().map_err(|err| format!("{err:?}"))?,
        Some(0)
    );
    entries.tag_group_1(b"ABCDEFGHI");
    entries.tag_group_2(7).var_data_field("test");
    let encoder = entries.parent().map_err(|err| format!("{err:?}"))?;
    assert_eq!(encoder.get_limit(), frame.len());
    assert_eq!(tool, frame);
    Ok(())
}
