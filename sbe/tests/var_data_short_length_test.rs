//! Strings with 16-bit lengths one after another, cut short or misdeclared.
//!
//! Decoders fuse the bounds tests of neighbouring tails (an entry block and
//! its first length prefix, a payload end and the next prefix), so a frame that
//! fails has to be told apart afterwards. Every truncation of a frame, with
//! every length prefix set to values around the bytes left, must still give
//! the values read before the fault and then the exact error of the first
//! field that does not fit, on the iterator, staged and message lanes. What
//! to expect is worked out here byte by byte, without generated code.
#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]
use std::error::Error;

mod common;
use common::{Paths, compile_and_run, generate};

#[test]
fn every_truncation_reports_the_first_field_that_does_not_fit() -> Result<(), Box<dyn Error>> {
    let schema = Paths::sbe_dir().join("tests/fixtures/schemas/var-data-short-lengths.xml");
    let (_schema, source) = generate(&schema, "var_data_short_lengths");
    compile_and_run(
        "var_data_short_lengths",
        &source,
        r###"
        use sbe_rt::DecodeError;
        type Seen = (Vec<Vec<u8>>, Option<DecodeError>);

        const TEXTS: [[&[u8]; 3]; 2] = [[b"T", b"", b"abc"], [b"T-42", b"de", b""]];
        const NOTES: [&[u8]; 2] = [b"ab", b"c"];
        const NAMES: [&str; 3] = ["tradeId", "buyer", "seller"];
        const GETTERS: [&str; 3] = ["trade_id", "buyer", "seller"];

        let mut frame = Vec::new();
        for v in [8u16, 1, 78, 0] { frame.extend_from_slice(&v.to_le_bytes()); }
        frame.extend_from_slice(&7u64.to_le_bytes());
        for v in [4u16, 2] { frame.extend_from_slice(&v.to_le_bytes()); }
        let mut prefixes = Vec::new();
        let mut put = |frame: &mut Vec<u8>, text: &[u8]| {
            prefixes.push(frame.len());
            frame.extend_from_slice(&(text.len() as u16).to_le_bytes());
            frame.extend_from_slice(text);
        };
        for texts in TEXTS {
            frame.extend_from_slice(&9u32.to_le_bytes());
            for t in texts { put(&mut frame, t); }
        }
        for t in NOTES { put(&mut frame, t); }

        fn short(field: &'static str, needed: usize, available: usize) -> DecodeError {
            DecodeError::BufferTooShort { field, needed, available }
        }
        // The string at `at`: its bytes, or why it cannot be read. A walk that
        // only passes over it does not test the schema maximum.
        fn text<'a>(buf: &'a [u8], at: &mut usize, name: &'static str, max: bool) -> Result<&'a [u8], DecodeError> {
            let left = buf.len() - *at;
            if left < 2 { return Err(short(name, 2, left)); }
            let len = u16::from_le_bytes([buf[*at], buf[*at + 1]]) as usize;
            if max && len == 65_535 {
                return Err(DecodeError::InvalidVarDataLength { field: name, length: 65_535, max_length: 65_534 });
            }
            if left < 2 + len { return Err(short(name, 2 + len, left)); }
            let data = &buf[*at + 2..*at + 2 + len];
            *at += 2 + len;
            Ok(data)
        }
        fn block(buf: &[u8], at: &mut usize, name: &'static str) -> Result<(), DecodeError> {
            let left = buf.len() - *at;
            if left < 4 { return Err(short(name, 4, left)); }
            *at += 4;
            Ok(())
        }

        fn want_iterated(buf: &[u8]) -> Seen {
            let mut seen = Vec::new();
            let mut at = 16;
            if let Err(e) = block(buf, &mut at, "trades") { return (seen, Some(e)); }
            for _ in 0..2 {
                let walk = |at: &mut usize| -> Result<(), DecodeError> {
                    block(buf, at, "trades")?;
                    for name in NAMES { text(buf, at, name, false)?; }
                    Ok(())
                };
                let mut entry = at + 4;
                if let Err(e) = walk(&mut at) { return (seen, Some(e)); }
                for name in GETTERS {
                    // A getter past a string that is too long still finds its own.
                    let start = entry;
                    match text(buf, &mut entry, name, true) {
                        Ok(v) => seen.push(v.to_vec()),
                        Err(e) => {
                            seen.push(format!("{e:?}").into_bytes());
                            entry = start;
                            let _ = text(buf, &mut entry, name, false);
                        }
                    }
                }
            }
            (seen, None)
        }
        fn got_iterated(buf: &[u8]) -> Seen {
            let d = FillsDecoder::try_decode(buf, 0).unwrap();
            let mut seen = Vec::new();
            let group = match d.trades() { Ok(g) => g, Err(e) => return (seen, Some(e)) };
            for entry in group {
                let entry = match entry { Ok(e) => e, Err(e) => return (seen, Some(e)) };
                for v in [entry.trade_id(), entry.buyer(), entry.seller()] {
                    seen.push(match v { Ok(v) => v.to_vec(), Err(e) => format!("{e:?}").into_bytes() });
                }
            }
            (seen, None)
        }

        fn want_staged(buf: &[u8]) -> Seen {
            let mut seen = Vec::new();
            let mut walk = || -> Result<(), DecodeError> {
                let mut at = 16;
                block(buf, &mut at, "trades")?;
                for _ in 0..2 {
                    block(buf, &mut at, "trades")?;
                    for name in NAMES { seen.push(text(buf, &mut at, name, true)?.to_vec()); }
                }
                for name in ["noteText", "memo"] { seen.push(text(buf, &mut at, name, true)?.to_vec()); }
                Ok(())
            };
            let error = walk().err();
            (seen, error)
        }
        fn got_staged(buf: &[u8]) -> Seen {
            let mut seen = Vec::new();
            let mut walk = || -> Result<(), DecodeError> {
                let after = FillsDecoder::try_decode(buf, 0)?.into_trades(|e| -> Result<_, DecodeError> {
                    let (id, e) = e.into_trade_id()?;
                    seen.push(id.to_vec());
                    let (buyer, e) = e.into_buyer()?;
                    seen.push(buyer.to_vec());
                    let (seller, e) = e.into_seller()?;
                    seen.push(seller.to_vec());
                    Ok(e)
                })?;
                let (note, after) = after.into_note_text()?;
                seen.push(note.to_vec());
                let (memo, _) = after.into_memo()?;
                seen.push(memo.to_vec());
                Ok(())
            };
            let error = walk().err();
            (seen, error)
        }

        fn want_memo(buf: &[u8]) -> Result<Vec<u8>, DecodeError> {
            let mut at = 16;
            block(buf, &mut at, "trades")?;
            for _ in 0..2 {
                block(buf, &mut at, "group entry")?;
                for name in NAMES { text(buf, &mut at, name, false)?; }
            }
            text(buf, &mut at, "noteText", false)?;
            text(buf, &mut at, "memo", true).map(<[u8]>::to_vec)
        }
        fn got_memo(buf: &[u8]) -> Result<Vec<u8>, DecodeError> {
            FillsDecoder::try_decode(buf, 0)?.memo().map(<[u8]>::to_vec)
        }

        let mut faults = 0;
        let mut check = |buf: &[u8]| {
            let (iterated, staged) = (want_iterated(buf), want_staged(buf));
            faults += usize::from(iterated.1.is_some()) + usize::from(staged.1.is_some());
            assert_eq!(got_iterated(buf), iterated, "iterator over {buf:?}");
            assert_eq!(got_staged(buf), staged, "stages over {buf:?}");
            assert_eq!(got_memo(buf), want_memo(buf), "memo in {buf:?}");
        };
        for end in 16..=frame.len() { check(&frame[..end].to_vec()); }
        let whole = want_staged(&frame);
        assert_eq!((whole.0.len(), whole.1), (8, None));
        for &at in &prefixes {
            let left = frame.len() - at - 2;
            for len in [0, 1, left.saturating_sub(1), left, left + 1, 65_534, 65_535] {
                let mut bent = frame.clone();
                bent[at..at + 2].copy_from_slice(&(len as u16).to_le_bytes());
                for end in 16..=bent.len() { check(&bent[..end].to_vec()); }
                // Room for the longest string, so only the maximum refuses it.
                bent.resize(70_000, 0);
                check(&bent);
            }
        }
        assert!(faults > 4_000, "only {faults} frames had a fault");
        "###,
    );
    Ok(())
}
