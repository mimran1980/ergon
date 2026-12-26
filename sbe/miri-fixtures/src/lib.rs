#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(dead_code)]
#![allow(unused)]

mod little_endian {
    include!(concat!(env!("OUT_DIR"), "/little_endian.rs"));
}

mod big_endian {
    include!(concat!(env!("OUT_DIR"), "/big_endian.rs"));
}

mod nested {
    include!(concat!(env!("OUT_DIR"), "/nested.rs"));
}

mod zero_length_header {
    include!(concat!(env!("OUT_DIR"), "/zero_length_header.rs"));
}

mod setters {
    include!(concat!(env!("OUT_DIR"), "/setters.rs"));
}

mod optional_tail {
    include!(concat!(env!("OUT_DIR"), "/optional_tail.rs"));
}

mod l2_depth {
    include!(concat!(env!("OUT_DIR"), "/l2_depth.rs"));
}

mod book_ticker {
    include!(concat!(env!("OUT_DIR"), "/book_ticker.rs"));
}

mod short_lengths {
    include!(concat!(env!("OUT_DIR"), "/short_lengths.rs"));
}

#[cfg(test)]
mod short_length_tests {
    use super::l2_depth::{L2DepthDecoder, Side};
    use super::short_lengths::{FillsDecoder, sbe_rt::DecodeError};

    /// Reads every string on each lane; returns how many were read.
    fn read_all(buf: &[u8]) -> usize {
        let mut read = 0;
        let Ok(decoder) = FillsDecoder::try_decode(buf, 0) else {
            return 0;
        };
        if let Ok(group) = decoder.trades() {
            for entry in group.flatten() {
                let texts = [entry.trade_id(), entry.buyer(), entry.seller()];
                read += texts.iter().flatten().map(|t| t.to_vec()).count();
            }
        }
        read += usize::from(decoder.memo().is_ok_and(|t| t.to_vec() == b"c"));
        let staged = decoder.into_trades(|e| -> Result<_, DecodeError> {
            let (id, e) = e.into_trade_id()?;
            let (buyer, e) = e.into_buyer()?;
            let (seller, e) = e.into_seller()?;
            read += [id.to_vec(), buyer.to_vec(), seller.to_vec()].len();
            Ok(e)
        });
        let note = staged.and_then(|after| after.into_note_text());
        read + usize::from(note.is_ok_and(|(t, _)| t.to_vec() == b"ab"))
    }

    /// Neighbouring tails share one bounds test and are then read unchecked.
    /// Every truncation, on a heap buffer of exactly that size.
    #[test]
    fn truncated_strings_stay_in_bounds() {
        let mut frame = Vec::new();
        for v in [8u16, 1, 78, 0, 7, 0, 0, 0, 4, 2] {
            frame.extend_from_slice(&v.to_le_bytes());
        }
        // Each entry's 4-byte block, spelled as a string: length 2, "\0\0".
        let entries: [&[u8]; 8] = [b"\0\0", b"T", b"", b"abc", b"\0\0", b"T-42", b"de", b""];
        for text in entries.into_iter().chain([&b"ab"[..], b"c"]) {
            frame.extend_from_slice(&(text.len() as u16).to_le_bytes());
            frame.extend_from_slice(text);
        }
        for end in 0..=frame.len() {
            let exact: Box<[u8]> = frame[..end].into();
            let read = read_all(&exact);
            assert_eq!(read == 14, end == frame.len(), "{read} strings of {end} bytes");
        }
    }

    /// `entry_at` tests the index only: the last entry ends with the buffer.
    #[test]
    fn entry_at_stays_in_bounds() -> Result<(), DecodeErrorOfL2> {
        let mut frame = Vec::new();
        for v in [18u16, 1, 720, 0] {
            frame.extend_from_slice(&v.to_le_bytes());
        }
        frame.extend_from_slice(&[0; 18]);
        for v in [21u16, 3] {
            frame.extend_from_slice(&v.to_le_bytes());
        }
        frame.extend_from_slice(&[1; 3 * 21]);
        let exact: Box<[u8]> = frame.into();
        let levels = L2DepthDecoder::try_decode(&exact, 0)?.levels()?;
        for i in 0..3 {
            assert_eq!(levels.entry_at(i)?.level().side(), Side::Ask);
        }
        assert!(levels.entry_at(3).is_err());
        assert!(levels.entry_at(usize::MAX).is_err());
        Ok(())
    }
    type DecodeErrorOfL2 = super::l2_depth::sbe_rt::DecodeError;

    /// `add_struct` tests a whole string entry once, then writes through a
    /// pointer: every copy path on a heap buffer of exactly the frame's size.
    #[test]
    fn string_entry_is_written_in_bounds() -> Result<(), Box<dyn std::error::Error>> {
        use super::short_lengths::{FillsEncoder, FillsFixedFields, TradesEntry};
        let lengths = [0, 1, 3, 4, 7, 8, 15, 16, 31, 63, 64, 65];
        for (n, len) in lengths.into_iter().enumerate() {
            let [id, buyer, seller] = [len, lengths[(n + 5) % 12], lengths[(n + 7) % 12]]
                .map(|len| vec![b'a' + n as u8; len]);
            let entry = TradesEntry { qty: 9, trade_id: &id, buyer: &buyer, seller: &seller };
            let size = 8 + 8 + 4 + 2 * (4 + 6 + id.len() + buyer.len() + seller.len()) + 7;
            let mut exact = vec![0u8; size].into_boxed_slice();
            let written = FillsEncoder::wrap_and_apply_header(&mut exact, 0)
                .fixed(&FillsFixedFields { seq: 1 })
                .trades(2, |g| {
                    g.add_struct(&entry)?;
                    g.add_struct(&entry)
                })?
                .note_text(b"ab")?
                .memo(b"c")?
                .encoded_length_with_header();
            assert_eq!(written, size);
            assert_eq!(read_all(&exact), 14, "strings of {len} bytes first");
        }
        Ok(())
    }

    /// `from_raw` copies a value it has range-tested.
    #[test]
    fn two_value_enum_reads_every_byte() {
        for raw in 0..=u8::MAX {
            let want = match raw {
                0 => Side::Bid,
                1 => Side::Ask,
                _ => Side::NullVal,
            };
            assert_eq!(Side::from_raw(raw), want);
        }
    }
}

#[cfg(test)]
mod unchecked_tier {
    use super::{book_ticker::*, l2_depth::*};

    const FRAME: usize = 450;
    const LEVELS: u16 = 20;

    fn fixed() -> L2DepthFixedFields {
        L2DepthFixedFields {
            isn: 7,
            esn: Some(9),
            event_source: EventSource::Replay,
            increment_type: IncrementType::Delta,
        }
    }

    fn level(i: u64) -> L2PriceLevel {
        L2PriceLevel::new(
            Decimal64U::new(100_000 + i * 7, -2),
            Decimal64U::new(1_000 + i * 13, -4),
            if i % 5 == 0 { None } else { Some(i as u16 + 1) },
            if i % 2 == 0 { Side::Bid } else { Side::Ask },
        )
    }

    /// Every unchecked group method (`add`, `add_struct`, `bulk_add`,
    /// `start_entry`) carves its blocks with `unwrap_unchecked`,
    /// `split_at_mut_unchecked` or `get_unchecked_mut`: each must write the
    /// bytes the checked chain writes, with no out-of-bounds access, on a
    /// buffer that is exactly the frame.
    #[test]
    fn unchecked_group_chain_matches_checked() -> Result<(), Box<dyn std::error::Error>> {
        let entries: Vec<LevelsEntry> = (0..u64::from(LEVELS))
            .map(|i| LevelsEntry { level: level(i) })
            .collect();
        let mut checked = [0x5Au8; FRAME];
        L2DepthEncoder::wrap_and_apply_header(&mut checked, 0)
            .fixed(&fixed())
            .levels(LEVELS, |g| g.bulk_add(&entries))?;

        let mut a = [0x5Au8; FRAME];
        // SAFETY: FRAME bytes hold the whole frame; each closure adds exactly LEVELS entries.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut a, 0) }
            .fixed(&fixed())
            .levels(LEVELS, |g| {
                for i in 0..u64::from(LEVELS) {
                    g.add(|e| {
                        e.level(level(i));
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
        assert_eq!(a, checked, "add");

        let mut b = [0x5Au8; FRAME];
        // SAFETY: as above.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut b, 0) }
            .fixed(&fixed())
            .levels(LEVELS, |g| {
                for e in &entries {
                    g.add_struct(e)?;
                }
                Ok(())
            })?;
        assert_eq!(b, checked, "add_struct");

        let mut c = [0x5Au8; FRAME];
        // SAFETY: as above.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut c, 0) }
            .fixed(&fixed())
            .levels(LEVELS, |g| g.bulk_add(&entries))?;
        assert_eq!(c, checked, "bulk_add");

        let mut d = [0x5Au8; FRAME];
        // SAFETY: as above.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut d, 0) }
            .fixed(&fixed())
            .levels(LEVELS, |g| {
                for i in 0..u64::from(LEVELS) {
                    g.start_entry()?.level(level(i));
                }
                Ok(())
            })?;
        assert_eq!(d, checked, "start_entry");
        Ok(())
    }

    #[test]
    fn unchecked_fixed_group_stops_after_failed_add() -> Result<(), Box<dyn std::error::Error>> {
        use super::l2_depth::sbe_rt::EncodeError;

        let mut buf = [0u8; FRAME];
        // SAFETY: FRAME bytes hold the entire group and fixed message. The
        // closure propagates the entry error instead of completing the frame.
        let result = unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
            .fixed(&fixed())
            .levels(LEVELS, |g| {
                let failed = g.add(|_entry| Err(EncodeError::EncodedLengthOverflow));
                assert!(matches!(failed, Err(EncodeError::EncodedLengthOverflow)));
                assert_eq!(g.written(), 0);
                assert!(g.start_entry().is_err(), "entry accepted after failure");
                assert!(g.bulk_add(&[LevelsEntry { level: level(0) }]).is_err());
                assert_eq!(g.written(), 0);
                failed
            });
        assert!(matches!(result, Err(EncodeError::EncodedLengthOverflow)));
        Ok(())
    }

    /// `decode_unchecked` reads the header and the fixed block through
    /// `read_bytes_unchecked` and `wrap_unchecked`; on a buffer that is exactly
    /// the frame every field and the group must read back.
    #[test]
    fn decode_unchecked_reads_whole_frame() -> Result<(), Box<dyn std::error::Error>> {
        let mut buf = [0u8; FRAME];
        L2DepthEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&fixed())
            .levels(LEVELS, |g| {
                for i in 0..u64::from(LEVELS) {
                    g.add(|e| {
                        e.level(level(i));
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
        // SAFETY: `buf` is one complete L2Depth frame.
        let d = unsafe { L2DepthDecoder::decode_unchecked(&buf, 0) };
        assert_eq!(d.isn(), 7);
        assert_eq!(d.levels()?.count(), usize::from(LEVELS));

        let mut frame = [0u8; 128];
        let len = BookTickerEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&BookTickerFixedFields {
                book_update_id: 7,
                bid_price: 6_500_012,
                bid_qty: 3,
                ask_price: 6_500_013,
                ask_qty: 9,
                price_exponent: -2,
                qty_exponent: -4,
            })
            .symbol(b"BTCUSDT")?
            .encoded_length_with_header();
        // SAFETY: `frame[..len]` is one complete BookTicker frame.
        let t = unsafe { BookTickerDecoder::decode_unchecked(&frame[..len], 0) };
        assert_eq!(t.bid_price(), 6_500_012);
        assert_eq!(t.symbol()?, b"BTCUSDT");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{big_endian, little_endian, nested, setters, zero_length_header};

    /// The composite, enum, set and bool setters write through
    /// `get_unchecked_mut` or a raw pointer. On a buffer that ends exactly at
    /// the block, from an unaligned offset, every setter on every encoder stage
    /// and on the raw writer must stay in bounds and land its bytes.
    #[test]
    fn unchecked_fixed_setters_stay_in_bounds() -> Result<(), Box<dyn std::error::Error>> {
        use setters::{
            BooleanType, Flags, Pair, SettersDecoder, SettersEncoder, SettersFixedFields, Side,
        };
        const OFFSET: usize = 3;
        let check = |buffer: &[u8]| -> Result<(), Box<dyn std::error::Error>> {
            let decoder = SettersDecoder::try_decode(buffer, OFFSET)?;
            assert_eq!(decoder.side(), Side::Sell);
            assert_eq!(decoder.flags().0, 0b11);
            assert_eq!(
                (decoder.pair().left(), decoder.pair().right()),
                (0x0102, 0x0304)
            );
            assert!(decoder.active_bool()?);
            Ok(())
        };
        let mut buffer = [0u8; OFFSET + SettersEncoder::compute_length_with_header()];

        let mut unfixed = SettersEncoder::try_wrap_and_apply_header(&mut buffer, OFFSET)?;
        unfixed
            .side(Side::Sell)
            .flags(Flags(0b11))
            .pair(Pair::new(0x0102, 0x0304))
            .active(BooleanType::F)
            .active_bool(true);
        check(&buffer)?;

        buffer.fill(0);
        let fields = SettersFixedFields {
            side: Side::Buy,
            flags: Flags(0),
            pair: Pair::new(0, 0),
            active: BooleanType::F,
        };
        let mut fixed =
            SettersEncoder::try_wrap_and_apply_header(&mut buffer, OFFSET)?.fixed(&fields);
        fixed
            .side(Side::Sell)
            .flags(Flags(0b11))
            .pair(Pair::new(0x0102, 0x0304))
            .active(BooleanType::F)
            .active_bool(true);
        check(&buffer)?;

        buffer.fill(0);
        let mut raw = SettersEncoder::try_wrap_and_apply_header(&mut buffer, OFFSET)?.raw_fixed();
        raw.side(Side::Sell)
            .flags(Flags(0b11))
            .pair(Pair::new(0x0102, 0x0304))
            .active(BooleanType::F)
            .active_bool(true);
        check(&buffer)?;
        Ok(())
    }

    /// A zero-length header and body make every length guard see N = 0: an
    /// offset past the buffer must be an error, never a pointer offset out
    /// of the allocation.
    #[test]
    fn zero_length_frame_rejects_offset_past_buffer() -> Result<(), Box<dyn std::error::Error>> {
        use zero_length_header::{AnyMessage, EmptyDecoder, EmptyEncoder};
        let buf = [0u8; 4];
        let mut out = [0u8; 4];
        for offset in [5usize, 100, usize::MAX] {
            assert!(EmptyDecoder::try_decode(&buf, offset).is_err());
            assert!(AnyMessage::try_decode(&buf, offset).is_err());
            assert!(AnyMessage::decode_frame(&buf, offset, 0).is_err());
            assert!(EmptyEncoder::try_wrap_and_apply_header(&mut out, offset).is_err());
            assert!(EmptyEncoder::try_wrap(&mut out, offset).is_err());
        }
        EmptyDecoder::try_decode(&buf, 4)?;
        AnyMessage::try_decode(&buf, 4)?;
        AnyMessage::decode_frame(&buf, 4, 0)?;
        Ok(())
    }

    #[test]
    fn zero_extent_try_wrap_rejects_offset_past_buffer() -> Result<(), Box<dyn std::error::Error>> {
        use zero_length_header::{EmptyDecoder, sbe_rt::DecodeError};

        let buf = [0u8; 4];
        for offset in [5, usize::MAX] {
            assert!(matches!(
                EmptyDecoder::try_wrap(&buf, offset, 0, 0),
                Err(DecodeError::BufferTooShort { .. })
            ));
        }
        let decoder = EmptyDecoder::try_wrap(&buf, buf.len(), 0, 0)?;
        assert!(decoder.get_metadata().remaining().is_empty());
        Ok(())
    }

    #[test]
    fn zero_extent_wrap_panics_past_buffer() {
        use zero_length_header::EmptyDecoder;

        let buf = [0u8; 4];
        let decoder = EmptyDecoder::wrap(&buf, buf.len(), 0, 0);
        assert!(decoder.get_metadata().remaining().is_empty());
        assert!(
            std::panic::catch_unwind(|| {
                let _ = EmptyDecoder::wrap(&buf, buf.len() + 1, 0, 0);
            })
            .is_err()
        );
    }

    #[test]
    fn little_endian_fixed_codec() -> Result<(), Box<dyn std::error::Error>> {
        let mut buffer = [0u8; little_endian::ProbeEncoder::compute_length_with_header()];
        let len = little_endian::ProbeEncoder::try_wrap_and_apply_header(&mut buffer, 0)?
            .fixed(&little_endian::ProbeFixedFields { value: 0x0102_0304 })
            .encoded_length_with_header();
        assert_eq!(&buffer[8..len], &[4, 3, 2, 1]);
        assert_eq!(
            little_endian::ProbeDecoder::try_from(&buffer[..len])?.value(),
            0x0102_0304
        );
        Ok(())
    }

    #[test]
    fn big_endian_fixed_codec() -> Result<(), Box<dyn std::error::Error>> {
        let mut buffer = [0u8; big_endian::ProbeEncoder::compute_length_with_header()];
        let len = big_endian::ProbeEncoder::try_wrap_and_apply_header(&mut buffer, 0)?
            .fixed(&big_endian::ProbeFixedFields { value: 0x0102_0304 })
            .encoded_length_with_header();
        assert_eq!(&buffer[8..len], &[1, 2, 3, 4]);
        assert_eq!(
            big_endian::ProbeDecoder::try_from(&buffer[..len])?.value(),
            0x0102_0304
        );
        Ok(())
    }

    #[test]
    fn nested_group_codec() -> Result<(), Box<dyn std::error::Error>> {
        let mut buffer = [0u8; 256];
        let len = nested::TreeEncoder::try_wrap_and_apply_header(&mut buffer, 0)?
            .fixed(&nested::TreeFixedFields {})
            .outer(1, |outer| {
                // Each entry completes with its tail (nested group / var-data),
                // so the closure returns that proof instead of `Ok(())`.
                outer.add(|mut entry| {
                    entry.value(7);
                    entry.inner(1, |inner| {
                        inner.add(|mut row| {
                            row.quantity(9);
                            row.label(b"miri")
                        })?;
                        Ok(())
                    })
                })?;
                Ok(())
            })?
            .encoded_length_with_header();
        nested::TreeDecoder::verify(&buffer[..len])?;
        let tree = nested::TreeDecoder::try_from(&buffer[..len])?;
        // Rows carry `label` var-data, so both levels are visit closures and
        // the inner walk returns the outer entry's completion directly.
        tree.into_outer(|entry| -> Result<_, nested::sbe_rt::DecodeError> {
            assert_eq!(entry.value(), 7);
            entry.into_inner(|row| {
                assert_eq!(row.quantity(), 9);
                let (label, complete) = row.into_label()?;
                assert_eq!(label, b"miri");
                Ok(complete)
            })
        })?;
        Ok(())
    }

    /// The entry-level nested-group methods reborrow the entry buffer for the
    /// closure and then keep writing through it. Both the counted and the
    /// unknown-size form, in one frame, with a write after each nested group.
    #[test]
    fn nested_group_reborrow_keeps_buffer_valid() -> Result<(), Box<dyn std::error::Error>> {
        let mut buffer = [0u8; 256];
        let len = nested::TreeEncoder::try_wrap_and_apply_header(&mut buffer, 0)?
            .fixed(&nested::TreeFixedFields {})
            .outer(2, |outer| {
                outer.add(|mut entry| {
                    entry.value(1);
                    entry.inner(2, |inner| {
                        inner.add(|mut row| {
                            row.quantity(10);
                            row.label(b"a")
                        })?;
                        inner.add(|mut row| {
                            row.quantity(11);
                            row.label(b"b")
                        })?;
                        Ok(())
                    })
                })?;
                outer.add(|mut entry| {
                    entry.value(2);
                    entry.inner_unknown_size(|inner| {
                        inner.add(|mut row| {
                            row.quantity(20);
                            row.label(b"cc")
                        })?;
                        Ok(())
                    })
                })?;
                Ok(())
            })?
            .encoded_length_with_header();
        // header 8 + outer dim 4 + entry 1 (4 + dim 4 + 2 * 13) + entry 2 (4 + dim 4 + 14)
        assert_eq!(len, 68);
        nested::TreeDecoder::verify(&buffer[..len])?;
        Ok(())
    }
}

/// Optional enum, set and composite fields that a short block leaves out:
/// version-0 message frames, and fixed-stride and nested group entries at
/// versions 0 and 1, every block length from the required extent up. Each
/// frame sits in an allocation of exactly its own length, so a read past the
/// block of the last entry is a read out of the allocation. Every getter, the
/// Debug impls, `validate()` and the domain DTO run on each frame. One test per
/// level, because Miri stops at the first undefined behaviour.
#[cfg(test)]
mod optional_tail_tests {
    use crate::optional_tail::{
        BooleanType, FlatDecoder, FlatDomain, GrpDecoder, GrpDomain, NestDecoder, NestDomain, Side,
        Wide,
    };

    const IMAGE: [u8; 18] = [
        0x0D, 0x0C, 0x0B, 0x0A, 2, 0x01, 0x02, 1, 3, 7, 0, 0, 0, 0xFB, 0xFF, 0xFF, 0xFF, 1,
    ];
    const PAIR_NULL: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 0x80];

    fn hdr(f: &mut Vec<u8>, block: usize, template: u16, version: u16) {
        for v in [block as u16, template, 77, version] {
            f.extend_from_slice(&v.to_le_bytes());
        }
    }

    fn dim(f: &mut Vec<u8>, block: usize, count: u16) {
        f.extend_from_slice(&(block as u16).to_le_bytes());
        f.extend_from_slice(&count.to_le_bytes());
    }

    macro_rules! check {
        ($d:expr, $bl:expr) => {{
            let d = &$d;
            let bl: usize = $bl;
            assert_eq!(d.a(), 0x0A0B_0C0D);
            if bl < 5 {
                assert_eq!(
                    (d.side(), d.raw_side()),
                    (Side::NullVal, Side::NullVal.raw())
                );
            }
            if bl < 7 {
                assert_eq!((d.wide(), d.raw_wide()), (None, Wide::NullVal.raw()));
            }
            if bl < 8 {
                assert_eq!(d.flag(), BooleanType::NullVal);
                assert!(d.flag_bool().is_err());
            }
            if bl < 9 {
                assert_eq!(d.flags().0, 0);
            }
            if bl < 17 {
                assert_eq!((d.pair().lo(), d.pair().hi()), (0, None));
                assert_eq!(d.pair_value().0, PAIR_NULL);
            }
            assert_eq!(d.later(), None);
            let _ = format!("{d:?} {:?}", d.validate());
        }};
    }

    /// Every getter, the Debug impl and `validate()`, with no assertion. It
    /// runs on every entry before any `check!`, so the last entry's read past
    /// the allocation is reached even when an earlier entry's read lands in its
    /// neighbour and would fail an assertion first.
    macro_rules! touch {
        ($d:expr) => {{
            let d = &$d;
            std::hint::black_box((
                d.side(),
                d.raw_side(),
                d.wide(),
                d.raw_wide(),
                d.flag(),
                d.flag_bool().is_ok(),
                d.flags().0,
                d.pair().lo(),
                d.pair().hi(),
                d.pair_value().0,
                d.later(),
            ));
            std::hint::black_box(format!("{d:?} {:?}", d.validate()));
        }};
    }

    #[test]
    fn message_optional_tail_stays_in_bounds() -> Result<(), Box<dyn std::error::Error>> {
        for bl in 4..=17 {
            let mut frame = Vec::new();
            hdr(&mut frame, bl, 1, 0);
            frame.extend_from_slice(&IMAGE[..bl]);
            let frame = frame.into_boxed_slice();
            let dec = FlatDecoder::try_decode(&frame, 0)?;
            check!(dec, bl);
            let _ = FlatDomain::try_from_decoder(dec);
        }
        Ok(())
    }

    #[test]
    fn group_entry_optional_tail_stays_in_bounds() -> Result<(), Box<dyn std::error::Error>> {
        for (bl, ver) in (4..=17).flat_map(|bl| [(bl, 0), (bl, 1)]) {
            let mut frame = Vec::new();
            hdr(&mut frame, 4, 2, ver);
            frame.extend_from_slice(&IMAGE[..4]);
            dim(&mut frame, bl, 2);
            frame.extend_from_slice(&IMAGE[..bl]);
            frame.extend_from_slice(&IMAGE[..bl]);
            let frame = frame.into_boxed_slice();
            let dec = GrpDecoder::try_decode(&frame, 0)?;
            for entry in dec.g()? {
                touch!(entry);
                std::hint::black_box((entry.raw_flags(), entry.raw_pair()));
            }
            for entry in dec.g()? {
                check!(entry, bl);
            }
            let _ = GrpDomain::try_from_decoder(dec);
        }
        Ok(())
    }

    /// Outer entries of block `bl`, each with two nested entries of block
    /// `21 - bl`.
    fn nested_frame(bl: usize, ver: u16) -> Box<[u8]> {
        let nbl = 21 - bl;
        let mut frame = Vec::new();
        hdr(&mut frame, 4, 3, ver);
        frame.extend_from_slice(&IMAGE[..4]);
        dim(&mut frame, bl, 2);
        for _ in 0..2 {
            frame.extend_from_slice(&IMAGE[..bl]);
            dim(&mut frame, nbl, 2);
            frame.extend_from_slice(&IMAGE[..nbl]);
            frame.extend_from_slice(&IMAGE[..nbl]);
        }
        frame.into_boxed_slice()
    }

    #[test]
    fn nested_entry_optional_tail_stays_in_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let sweep = || (4..=17).flat_map(|bl| [(bl, 0), (bl, 1)]);
        // Every frame is read before any is checked: at the first block length
        // only the outer entries read short (into the nested dimensions), and
        // their check would fail before a later frame reads past the allocation.
        for (bl, ver) in sweep() {
            let frame = nested_frame(bl, ver);
            let dec = NestDecoder::try_decode(&frame, 0)?;
            for entry in dec.h()? {
                let entry = entry?;
                touch!(entry);
                std::hint::black_box((entry.raw_flags(), entry.raw_pair()));
                for nested in entry.n()? {
                    touch!(nested);
                    std::hint::black_box((nested.raw_flags(), nested.raw_pair()));
                }
            }
            let _ = NestDomain::try_from_decoder(dec);
        }
        for (bl, ver) in sweep() {
            let frame = nested_frame(bl, ver);
            let dec = NestDecoder::try_decode(&frame, 0)?;
            for entry in dec.h()? {
                let entry = entry?;
                check!(entry, bl);
                for nested in entry.n()? {
                    check!(nested, 21 - bl);
                }
            }
        }
        Ok(())
    }
}
