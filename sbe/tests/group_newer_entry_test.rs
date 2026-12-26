//! A group of plain numbers written by a newer schema, whose entries are longer
//! than this one's. `next` steps by a constant for this schema's own size and by
//! the wire's block length for a longer one: both must visit the same entries
//! from any position the group can be in.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{Paths, compile_and_run, generate};

#[test]
fn longer_entries_are_read_from_any_position() {
    let schema = Paths::sbe_dir().join("benchmarks/schemas/orderbook.xml");
    let source = generate(&schema, "newer_entry").1;
    compile_and_run(
        "newer_entry",
        &source,
        r#"
        /// `count` entries of `size` bytes: this schema's 20, then bytes it does not know.
        fn frame(size: u16, count: u16) -> Vec<u8> {
            let mut b = Vec::new();
            for v in [0u16, 1, 1, 0, size, count] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            for i in 0..i64::from(count) {
                b.extend_from_slice(&(100 + i).to_le_bytes());
                b.extend_from_slice(&(-i).to_le_bytes());
                b.extend_from_slice(&(i as u32 + 7).to_le_bytes());
                b.resize(b.len() + usize::from(size) - 20, 0xEE);
            }
            b
        }
        fn ids<'a>(entries: impl Iterator<Item = LevelsEntryDecoder<'a>>) -> Vec<i64> {
            entries.map(|e| {
                assert_eq!((e.qty(), e.num_orders()), (100 - e.price(), (e.price() - 93) as u32));
                e.price() - 100
            }).collect()
        }
        for size in [20, 21, 28, 64] {
            for count in [0u16, 1, 2, 9] {
                let buf = frame(size, count);
                let n = i64::from(count);
                let d = BookSnapshotDecoder::try_decode(&buf, 0)?;
                assert_eq!(ids(d.levels()?), (0..n).collect::<Vec<_>>(), "{size}-byte entries, getters");
                for skip in 0..=count {
                    let mut g = d.levels()?;
                    g.skip_n(usize::from(skip))?;
                    let first = g.next().map(|e| e.price() - 100);
                    assert_eq!(first, (skip < count).then_some(i64::from(skip)), "{size}-byte entries, skip {skip}");
                    assert_eq!(ids(&mut g), (i64::from(skip) + 1..n).collect::<Vec<_>>(), "after skip {skip}");
                    assert_eq!(ids(g.rewind()), (0..n).collect::<Vec<_>>(), "after rewind");
                }
                let mut it = d.into_levels()?;
                assert_eq!(ids(&mut it), (0..n).collect::<Vec<_>>(), "{size}-byte entries, into_levels");
                let _ = it.finish()?;
            }
        }
        "#,
    );
}
