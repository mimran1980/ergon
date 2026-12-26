//! `add_struct` on a group whose entries hold strings: the whole entry as one
//! value, checked against the buffer once. It must write the bytes `add` writes
//! and refuse what `add` refuses, leaving the group as it was.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{Paths, compile_and_run, generate};

const PRELUDE: &str = r#"
        fn text(len: usize, seed: u8) -> Vec<u8> {
            (0..len).map(|i| seed.wrapping_add(i as u8)).collect()
        }
        fn entry<'a>(i: u64, t: &'a [Vec<u8>; 3]) -> FillsEntry<'a> {
            FillsEntry { ts: 10 + i, price: -5 - i as i64, qty: 7, id: &t[0], buyer_order_id: &t[1], seller_order_id: &t[2] }
        }
        const FIXED: TradesFixedFields = TradesFixedFields { seq: 9 };
        /// Message header, block and group dimension header.
        const HEAD: usize = 8 + 8 + 4;
"#;

fn run(module: &str, body: &str) {
    let schema = Paths::sbe_dir().join("benchmarks/schemas/trades.xml");
    let source = generate(&schema, module).1;
    compile_and_run(module, &source, &format!("{PRELUDE}{body}"));
}

/// Every copy path (empty, 1 to 3 bytes, the overlapping chunks, `memcpy`), next to `add`.
#[test]
fn add_struct_writes_the_bytes_add_writes() {
    run(
        "add_struct_text_bytes",
        r#"
        let lengths = [0, 1, 3, 4, 7, 8, 15, 16, 31, 32, 63, 64, 65, 300];
        for (n, &a) in lengths.iter().enumerate() {
            let texts = [
                [text(a, 1), text(lengths[(n + 5) % 14], 90), text(lengths[(n + 9) % 14], 170)],
                [text(3, 7), text(a, 33), text(0, 0)],
            ];
            let len = HEAD + texts.iter().map(|t| 24 + t.iter().map(|v| 2 + v.len()).sum::<usize>()).sum::<usize>();
            let (mut one, mut two) = (vec![0xAAu8; len], vec![0x55u8; len]);
            let stage = TradesEncoder::wrap_and_apply_header(&mut one, 0).fixed(&FIXED).fills(2, |g| {
                for (i, t) in texts.iter().enumerate() {
                    g.add_struct(&entry(i as u64, t))?;
                }
                Ok(())
            })?;
            assert_eq!(stage.encoded_length_with_header(), len);
            TradesEncoder::wrap_and_apply_header(&mut two, 0).fixed(&FIXED).fills(2, |g| {
                for (i, t) in texts.iter().enumerate() {
                    let v = entry(i as u64, t);
                    g.add(|mut e| {
                        e.ts(v.ts).price(v.price).qty(v.qty);
                        e.id(v.id)?.buyer_order_id(v.buyer_order_id)?.seller_order_id(v.seller_order_id)
                    })?;
                }
                Ok(())
            })?;
            assert_eq!(one, two, "first text of {a} bytes");
        }
        "#,
    );
}

/// An entry that does not fit, a text over its prefix's maximum and an entry past the count are
/// each refused before a byte is written, and the group goes on from where it was.
#[test]
fn add_struct_refuses_without_writing() {
    run(
        "add_struct_text_refuses",
        r#"
        let t = [text(5, 1), text(6, 2), text(7, 3)];
        let long = [text(65_535, 1), Vec::new(), Vec::new()];
        let need = 24 + 3 * 2 + 5 + 6 + 7;
        for short in [1, 2, 9, need - 24, need - 1, need] {
            let mut buf = vec![0xAAu8; HEAD + need + need - short];
            let failed = TradesEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&FIXED).fills(2, |g| {
                g.add_struct(&entry(0, &t))?;
                g.add_struct(&entry(1, &t))
            });
            let Err(error) = failed else { panic!("{short} bytes short was accepted") };
            assert_eq!(error, sbe_rt::EncodeError::BufferTooShort { field: "group entry", needed: need, available: need - short });
            assert!(buf[HEAD + need..].iter().all(|b| *b == 0xAA), "{short} bytes short wrote past the first entry");
        }

        let mut buf = vec![0xAAu8; HEAD + need];
        let stage = TradesEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&FIXED).fills(1, |g| {
            let over = g.add_struct(&entry(0, &long));
            assert_eq!(over, Err(sbe_rt::EncodeError::VarDataTooLong { field: "id", max_length: 65_534, actual: 65_535 }));
            g.add_struct(&entry(0, &t))?;
            assert_eq!(g.add_struct(&entry(1, &t)), Err(sbe_rt::EncodeError::GroupFull { declared: 1, attempted: 2 }));
            Ok(())
        })?;
        assert_eq!(stage.encoded_length_with_header(), HEAD + need);
        let d = TradesDecoder::try_decode(&buf, 0)?;
        let first = d.fills()?.next().ok_or("no entry")??;
        assert_eq!((first.ts(), first.id()?, first.seller_order_id()?), (10, &t[0][..], &t[2][..]));
        "#,
    );
}
