//! Group entries that hold a group and strings, cut short or misdeclared.
//!
//! The iterator walks an entry's tails to find the next entry and keeps where
//! each one starts and ends, and a walk over an entry tests the block together
//! with the header after it. Both must stay invisible: every truncation of a
//! frame, with every length and block length set to values around the bytes
//! left, must still give the values read before the fault and then the exact
//! error of the first part that does not fit. The entry's first tail is taken
//! with and without a `sinceVersion`, and block lengths with 16 and 32 bits,
//! because the two tests are only joined for the first of each. What to expect
//! is worked out here byte by byte, without generated code.
#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]
use std::error::Error;

mod common;
use common::{compile_and_run, generate_inline};
use ergo_sbe::GenerationConfig;

fn schema(block_length: &str, fills_since: u16) -> String {
    format!(
        r#"<messageSchema package="tails" id="79" version="1" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="{block_length}"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>
    <composite name="varStringEncoding">
      <type name="length" primitiveType="uint16"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  <message name="Book" id="1">
    <group name="rows" id="1" dimensionType="groupSizeEncoding">
      <field name="price" id="2" type="uint32"/>
      <group name="fills" id="3" dimensionType="groupSizeEncoding" sinceVersion="{fills_since}">
        <field name="qty" id="4" type="uint8"/>
        <data name="tag" id="5" type="varStringEncoding"/>
      </group>
      <data name="venue" id="6" type="varStringEncoding"/>
      <data name="note" id="7" type="varStringEncoding" sinceVersion="1"/>
    </group>
    <data name="memo" id="8" type="varStringEncoding"/>
  </message>
</messageSchema>"#
    )
}

const BODY: &str = r###"
        use sbe_rt::DecodeError;
        type Seen = (Vec<Vec<u8>>, Option<DecodeError>);

        /// Bytes of a group header: the block length and a 16-bit count.
        const DIM: usize = BLOCK_BYTES + 2;
        const ROWS: [(u32, &[(u8, &[u8])], &[u8], &[u8]); 3] = [
            (7, &[(1, b"ab"), (2, b"")], b"XNAS", b"n"),
            (8, &[], b"", b"note"),
            (9, &[(3, b"c")], b"V", b""),
        ];

        /// A version `ver` frame, and where its block lengths and its string lengths are.
        fn frame(ver: u16) -> (Vec<u8>, Vec<usize>, Vec<usize>) {
            let (mut f, mut blocks, mut texts) = (Vec::new(), Vec::new(), Vec::new());
            for v in [0, 1, 79, ver] { f.extend_from_slice(&u16::to_le_bytes(v)); }
            let mut dim = |f: &mut Vec<u8>, block: u64, count: usize| {
                blocks.push(f.len());
                f.extend_from_slice(&block.to_le_bytes()[..BLOCK_BYTES]);
                f.extend_from_slice(&(count as u16).to_le_bytes());
            };
            let mut text = |f: &mut Vec<u8>, t: &[u8]| {
                texts.push(f.len());
                f.extend_from_slice(&(t.len() as u16).to_le_bytes());
                f.extend_from_slice(t);
            };
            dim(&mut f, 4, ROWS.len());
            for (price, fills, venue, note) in ROWS {
                f.extend_from_slice(&price.to_le_bytes());
                if ver >= FILLS_SINCE {
                    dim(&mut f, 1, fills.len());
                    for (qty, tag) in fills { f.push(*qty); text(&mut f, tag); }
                }
                text(&mut f, venue);
                if ver >= 1 { text(&mut f, note); }
            }
            text(&mut f, b"memo");
            (f, blocks, texts)
        }

        /// Reads the wire by hand: the field named is the one the error must name.
        struct Wire<'a> { buf: &'a [u8], at: usize, ver: u16 }
        impl<'a> Wire<'a> {
            fn take(&mut self, field: &'static str, needed: usize) -> Result<&'a [u8], DecodeError> {
                let available = self.buf.len() - self.at;
                if needed > available { return Err(DecodeError::BufferTooShort { field, needed, available }); }
                self.at += needed;
                Ok(&self.buf[self.at - needed..self.at])
            }
            /// Block length and count. A bent length can make other bytes read as a
            /// group header; entries shorter than their `needed` bytes are refused.
            fn dim(&mut self, field: &'static str, needed: usize) -> Result<(usize, usize), DecodeError> {
                let d = self.take(field, DIM)?;
                let mut block = [0u8; 8];
                block[..BLOCK_BYTES].copy_from_slice(&d[..BLOCK_BYTES]);
                let available = u64::from_le_bytes(block) as usize;
                let count = u16::from_le_bytes([d[DIM - 2], d[DIM - 1]]) as usize;
                if count > 0 && available < needed {
                    return Err(DecodeError::BufferTooShort { field, needed, available });
                }
                Ok((available, count))
            }
            fn text(&mut self, field: &'static str) -> Result<&'a [u8], DecodeError> {
                let p = self.take(field, 2)?;
                let len = u16::from_le_bytes([p[0], p[1]]) as usize;
                self.at -= 2;
                Ok(&self.take(field, 2 + len)?[2..])
            }
            /// One entry of `rows`: every value it holds, in wire order.
            fn row(&mut self, field: &'static str, block: usize) -> Result<Vec<Vec<u8>>, DecodeError> {
                let mut seen = vec![self.take(field, block)?[..4].to_vec()];
                if self.ver >= FILLS_SINCE {
                    let (block, count) = self.dim("fills", 1)?;
                    for _ in 0..count {
                        seen.push(self.take("group entry", block)?[..1].to_vec());
                        seen.push(self.text("tag")?.to_vec());
                    }
                }
                seen.push(self.text("venue")?.to_vec());
                seen.push(if self.ver >= 1 { self.text("note")?.to_vec() } else { Vec::new() });
                Ok(seen)
            }
        }

        fn want_iterated(buf: &[u8], ver: u16) -> Seen {
            let mut w = Wire { buf, at: 8, ver };
            let mut seen = Vec::new();
            let mut walk = || -> Result<(), DecodeError> {
                let (block, count) = w.dim("rows", 4)?;
                for _ in 0..count {
                    let from = w.at;
                    seen.extend(w.row("rows", block)?);
                    seen.push(format!("{} bytes", w.at - from).into_bytes());
                }
                Ok(())
            };
            let error = walk().err();
            (seen, error)
        }
        /// What a getter gave, empty for a field the version lacks: the getter says so.
        fn held<T: Default>(ver: u16, since: u16, got: Result<T, DecodeError>) -> Result<T, DecodeError> {
            if ver >= since { return got; }
            assert!(matches!(got, Err(DecodeError::FieldNotInVersion { .. })));
            Ok(T::default())
        }
        fn got_iterated(buf: &[u8], ver: u16) -> Seen {
            let mut seen = Vec::new();
            let mut walk = || -> Result<(), DecodeError> {
                for row in BookDecoder::try_decode(buf, 0)?.rows()? {
                    let row = row?;
                    let fills = || held(ver, FILLS_SINCE, row.fills().and_then(|fills| {
                        let mut seen = Vec::new();
                        for fill in fills {
                            let fill = fill?;
                            seen.extend([vec![fill.qty()], fill.tag()?.to_vec()]);
                        }
                        Ok(seen)
                    }));
                    let note = || held(ver, 1, row.note());
                    // Last to first, then first to last: no getter depends on an earlier one.
                    let last_first = (note()?, row.venue()?, fills()?);
                    let (fills, venue, note) = (fills()?, row.venue()?, note()?);
                    assert_eq!((note, venue, &fills), (last_first.0, last_first.1, &last_first.2));
                    seen.push(row.price().to_le_bytes().to_vec());
                    seen.extend(fills);
                    seen.extend([venue.to_vec(), note.to_vec()]);
                    seen.push(format!("{} bytes", row.encoded_length()?).into_bytes());
                }
                Ok(())
            };
            let error = walk().err();
            (seen, error)
        }
        /// The last string of the message, behind a walk over every entry.
        fn want_memo(buf: &[u8], ver: u16) -> Result<Vec<u8>, DecodeError> {
            let mut w = Wire { buf, at: 8, ver };
            let (block, count) = w.dim("rows", 4)?;
            for _ in 0..count { w.row("group entry", block)?; }
            w.text("memo").map(<[u8]>::to_vec)
        }
        fn got_memo(buf: &[u8]) -> Result<Vec<u8>, DecodeError> {
            BookDecoder::try_decode(buf, 0)?.memo().map(<[u8]>::to_vec)
        }

        for ver in [0, 1] {
            let (whole, blocks, texts) = frame(ver);
            let mut faults = 0;
            let mut check = |buf: &[u8]| {
                let want = want_iterated(buf, ver);
                faults += usize::from(want.1.is_some());
                assert_eq!(got_iterated(buf, ver), want, "iterator, version {ver}, over {buf:?}");
                assert_eq!(got_memo(buf), want_memo(buf, ver), "memo, version {ver}, in {buf:?}");
            };
            check(&whole);
            assert_eq!(want_memo(&whole, ver), Ok(b"memo".to_vec()));
            for end in 8..whole.len() { check(&whole[..end].to_vec()); }
            for &at in &texts {
                let left = whole.len() - at - 2;
                for len in [0, 1, left - 1, left, left + 1, 65_534] {
                    let mut bent = whole.clone();
                    bent[at..at + 2].copy_from_slice(&(len as u16).to_le_bytes());
                    for end in at..=bent.len() { check(&bent[..end].to_vec()); }
                }
            }
            for &at in &blocks {
                let own = u64::from(whole[at]);
                let left = (whole.len() - at - DIM) as u64;
                let most = u64::MAX >> (64 - 8 * BLOCK_BYTES);
                for block in [own + 1, own + 3, left.max(own), left + 1, 65_535, most - 7, most] {
                    let mut bent = whole.clone();
                    bent[at..at + BLOCK_BYTES].copy_from_slice(&block.to_le_bytes()[..BLOCK_BYTES]);
                    for end in at..=bent.len() { check(&bent[..end].to_vec()); }
                }
            }
            assert!(faults > 500, "only {faults} frames had a fault");
        }
"###;

#[test]
fn every_fault_in_an_entry_with_a_group_and_strings_is_reported_where_it_is()
-> Result<(), Box<dyn Error>> {
    for (block_length, block_bytes) in [("uint16", 2), ("uint32", 4)] {
        for fills_since in [0, 1] {
            let module = format!("entry_tails_{block_length}_v{fills_since}");
            let source = generate_inline(
                &schema(block_length, fills_since),
                GenerationConfig::new(&module),
            )?;
            let consts = format!(
                "const BLOCK_BYTES: usize = {block_bytes}; const FILLS_SINCE: u16 = {fills_since};"
            );
            compile_and_run(&module, &source, &format!("{consts}{BODY}"));
        }
    }
    Ok(())
}
