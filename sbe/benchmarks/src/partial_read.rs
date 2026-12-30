//! Reads shared by the Criterion and Callgrind parity arms.

use crate::{
    ergo_car::{self, CarDecoder, sbe_rt::DecodeError},
    parity_group_with_data::{TestMessage1Decoder, TestMessage1Encoder, TestMessage1FixedFields},
    sbe_tool_car::sbe_tool::{ReadBuf, message_header_codec::MessageHeaderDecoder},
    sbe_tool_car_body_decoder,
};

const HEADER_LENGTH: usize = CarDecoder::HEADER_LENGTH;

/// Borrow just the standard header shared by the Car and TestMessage1 schemas.
///
/// # Errors
/// Returns an error when the frame has fewer than eight bytes.
pub fn header_prefix(frame: &[u8]) -> Result<&[u8; HEADER_LENGTH], DecodeError> {
    frame.first_chunk().ok_or(DecodeError::BufferTooShort {
        field: "message header",
        needed: HEADER_LENGTH,
        available: frame.len(),
    })
}

/// Read template ID, schema ID and version with the generated ergo-sbe header.
///
/// Through the view over the frame, as sbe-tool's arm and the book's example read it. The value
/// `MessageHeader(*bytes)` is one 8-byte load that is then split into fields, which costs more
/// instructions once the caller puts the fields together again.
#[inline]
pub fn ergo_header(bytes: &[u8; HEADER_LENGTH]) -> (u16, u16, u16) {
    // SAFETY: `bytes` is exactly one header long.
    let header = unsafe { ergo_car::MessageHeaderDecoder::wrap_unchecked(bytes, 0) };
    (header.template_id(), header.schema_id(), header.version())
}

/// Read the same three wire members with the generated sbe-tool header.
#[inline]
pub fn tool_header(bytes: &[u8; HEADER_LENGTH]) -> (u16, u16, u16) {
    let header = MessageHeaderDecoder::default().wrap(ReadBuf::new(bytes), 0);
    (header.template_id(), header.schema_id(), header.version())
}

/// A Car frame with its header and fixed-block extent verified in setup.
#[derive(Clone, Copy)]
pub struct CarBody<'a> {
    frame: &'a [u8],
    block_length: u16,
    version: u16,
}

impl<'a> TryFrom<&'a [u8]> for CarBody<'a> {
    type Error = DecodeError;

    fn try_from(frame: &'a [u8]) -> Result<Self, Self::Error> {
        let decoder = CarDecoder::try_from(frame)?;
        Ok(Self {
            frame,
            // The acting length came from this schema's u16 header member.
            block_length: decoder.acting_block_length() as u16,
            version: decoder.acting_version(),
        })
    }
}

impl CarBody<'_> {
    /// Wrap the body and read serial number and model year with ergo-sbe.
    #[inline]
    pub fn ergo_fields(self) -> (u64, u16) {
        // SAFETY: construction checked the header and the version-aware extent.
        let car = unsafe {
            CarDecoder::wrap_unchecked(self.frame, 0, usize::from(self.block_length), self.version)
        };
        (car.serial_number(), car.model_year())
    }

    /// Wrap the body and read the same two fields with sbe-tool.
    #[inline]
    pub fn tool_fields(self) -> (u64, u16) {
        let car = sbe_tool_car_body_decoder(self.frame, 0, self.block_length, self.version);
        (car.serial_number(), car.model_year())
    }
}

/// A TestMessage1 frame with its header and fixed-block extent verified in setup.
#[derive(Clone, Copy)]
pub struct TestMessage1Body<'a> {
    frame: &'a [u8],
    block_length: u16,
    version: u16,
}

impl<'a> TryFrom<&'a [u8]> for TestMessage1Body<'a> {
    type Error = crate::parity_group_with_data::sbe_rt::DecodeError;

    fn try_from(frame: &'a [u8]) -> Result<Self, Self::Error> {
        let decoder = TestMessage1Decoder::try_from(frame)?;
        Ok(Self {
            frame,
            // The acting length came from this schema's u16 header member.
            block_length: decoder.acting_block_length() as u16,
            version: decoder.acting_version(),
        })
    }
}

impl TestMessage1Body<'_> {
    /// Wrap the body and read tag1 with ergo-sbe.
    #[inline]
    pub fn ergo_fields(self) -> u32 {
        // SAFETY: construction checked the header and the version-aware extent.
        let message = unsafe {
            TestMessage1Decoder::wrap_unchecked(
                self.frame,
                0,
                usize::from(self.block_length),
                self.version,
            )
        };
        message.tag1()
    }

    /// Wrap the body and read tag1 with sbe-tool.
    #[inline]
    pub fn tool_fields(self) -> u32 {
        use sbe_tool_group_with_data::{
            ReadBuf, message_header_codec, test_message_1_codec::TestMessage1Decoder,
        };
        TestMessage1Decoder::default()
            .wrap(
                ReadBuf::new(self.frame),
                message_header_codec::ENCODED_LENGTH,
                self.block_length,
                self.version,
            )
            .tag_1()
    }
}

/// Encode the TestMessage1 frame used by the full group-with-data arms.
///
/// # Errors
/// Returns any error from computing the encoded length or encoding the fixture.
pub fn test_message1_fixture() -> Result<Vec<u8>, crate::parity_group_with_data::sbe_rt::EncodeError>
{
    let data = b"test";
    let length = TestMessage1Encoder::compute_length()
        .entries(1)
        .var_data_field(data.len())?
        .encoded_length_with_header();
    let mut frame = vec![0; length];
    let written = TestMessage1Encoder::try_wrap_and_apply_header(&mut frame, 0)?
        .fixed(&TestMessage1FixedFields { tag1: 42 })
        .entries(1, |group| {
            group.add(|mut entry| {
                entry.tag_group1(*b"ABCDEFGHI").tag_group2(7);
                entry.var_data_field(data)
            })?;
            Ok(())
        })?
        .encoded_length_with_header();
    assert_eq!(written, length);
    Ok(frame)
}
