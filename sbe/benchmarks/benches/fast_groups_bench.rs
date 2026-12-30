//! Fast-groups fixtures: group encode and decode on two message shapes.
//!
//! | Message | Shape |
//! |---|---|
//! | `L2Depth` | 18-byte block, one group of 20 fixed-stride entries (21 bytes, one composite each), 450-byte frame |
//! | `Trades` | 8-byte block, one group of 10 entries, each a 24-byte block and three var-data strings |
//! | `BookSnapshot` (`ob/` arms) | primitive-only group, 20 entries of 20 bytes (`i64`, `i64`, `u32`): the probe for plain `to_le_bytes` field writes |
//!
//! Encode arms: builder `add`, `add_struct`, `bulk_add`, `<group>_from`, the
//! message holder, the `*_unchecked` tier, the same frame written by hand and,
//! for `ob/`, sbe-tool. The `ticker/` arms are a fixed block and one var-data
//! field. Decode arms: `try_decode` plus a read of every field, the `into_*`
//! chain, random-access accessors and the memoised decoder.
//!
//! Shared-handler decode arms (`l2/shared/*`, `trades/shared/*`): one decoded
//! message goes by reference to four `#[inline(never)]` handlers, on four lanes
//! (random access, `memoized()`, `into_*`, and `ordered()` doing all four
//! handlers' work in one pass). They decide whether the decode lanes need work.
//!
//! Every arm is checked before timing: encode arms against a frame written by
//! hand (plain slice writes, no generated code), decode arms against a
//! checksum computed from the source values.
//!
//! The `l2/encode/add` arm builds each `L2PriceLevel` from plain numbers
//! inside the timed call (the composite is staged in a `[u8; 21]` and copied),
//! while `add_struct` and `bulk_add` take entries built before timing, so the
//! first is not a like-for-like of the other two: it is the realistic caller.
//!
//! ## Modes
//!
//! - default: Criterion (`cargo bench -p ergo-sbe-benchmarks --bench fast_groups_bench`).
//! - `FAST_GROUPS_PERCENTILES=1`: one table of n, min, p50, p99, p99.99 and
//!   max per arm. One sample is the mean of 1,000 back-to-back operations, so
//!   each max is the slowest *batch mean*: a stall of `x` ns shows as
//!   `x / 1000` per operation. `FAST_GROUPS_BATCH=1` times single calls, for the
//!   tail: every sample then carries the `clock` arm's cost, and it needs a
//!   counter tick near 1 ns (Graviton3 has one, Apple's is 41.67 ns).
//!   `FAST_GROUPS_QUICK=1` is a short run; `FAST_GROUPS_HISTOGRAM=1` prints
//!   `arm, picoseconds, count` rows instead, so that runs can be pooled.
//! - `FAST_GROUPS_COUNT=<n>`: each arm `n` times with no clock, for Callgrind.
//!
//! `FAST_GROUPS_ARM=<name>` keeps one arm in the last two modes.
//!
//! Timings are valid only on a quiet machine: note `uptime` with each result.

#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]
#![allow(missing_docs, unsafe_code)]

use std::hint::black_box;

use criterion::Criterion;
use ergo_sbe_benchmarks::book_ticker as bt;
use ergo_sbe_benchmarks::ergo_car as car;
use ergo_sbe_benchmarks::l2_depth as l2;
use ergo_sbe_benchmarks::order_update as ou;
use ergo_sbe_benchmarks::orderbook as ob;
use ergo_sbe_benchmarks::sbe_tool_ob::sbe_tool as tool;
use ergo_sbe_benchmarks::trades as tr;
use hdrhistogram::Histogram;

#[path = "_common.rs"]
mod common;

const LEVELS: usize = 20;
const TRADES: usize = 10;
const L2_FRAME: usize = 8 + 18 + 4 + LEVELS * 21;
const TRADES_FRAME: usize = 8 + 8 + 4 + TRADES * (24 + 3 * 2 + 9 + 12 + 12);

/// One level as plain numbers: the composite is built inside the timed arm.
#[derive(Clone, Copy)]
struct Level {
    price: (u64, i8),
    qty: (u64, i8),
    /// Raw wire value, 0 is the schema's null.
    orders: u16,
    side: l2::Side,
}

struct L2Src {
    isn: u64,
    esn: u64,
    levels: Vec<Level>,
    /// The same levels as prebuilt entries, for `add_struct` and `bulk_add`.
    entries: Vec<l2::LevelsEntry>,
}

fn level_composite(l: &Level) -> l2::L2PriceLevel {
    l2::L2PriceLevel::new(
        l2::Decimal64U::new(l.price.0, l.price.1),
        l2::Decimal64U::new(l.qty.0, l.qty.1),
        Some(l.orders),
        l.side,
    )
}

fn l2_src() -> L2Src {
    let levels: Vec<Level> = (0..LEVELS as u64)
        .map(|i| Level {
            price: (100_000 + i * 7, -2),
            qty: (1_000 + i * 13, -4),
            orders: if i % 5 == 0 { 0 } else { i as u16 + 1 },
            side: if i < 10 { l2::Side::Bid } else { l2::Side::Ask },
        })
        .collect();
    let entries = levels
        .iter()
        .map(|l| l2::LevelsEntry {
            level: level_composite(l),
        })
        .collect();
    L2Src {
        isn: 0x0102_0304_0506_0708,
        esn: 7,
        levels,
        entries,
    }
}

fn l2_fixed(s: &L2Src) -> l2::L2DepthFixedFields {
    l2::L2DepthFixedFields {
        isn: s.isn,
        esn: Some(s.esn),
        event_source: l2::EventSource::Replay,
        increment_type: l2::IncrementType::Delta,
    }
}

/// The L2Depth frame written with plain slice writes, independent of the codec.
fn l2_reference(s: &L2Src) -> Vec<u8> {
    let mut b = Vec::with_capacity(L2_FRAME);
    for v in [18u16, 1, 720, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&s.isn.to_le_bytes());
    b.extend_from_slice(&s.esn.to_le_bytes());
    b.extend_from_slice(&[
        l2::EventSource::Replay as u8,
        l2::IncrementType::Delta as u8,
    ]);
    b.extend_from_slice(&21u16.to_le_bytes());
    b.extend_from_slice(&(LEVELS as u16).to_le_bytes());
    for l in &s.levels {
        b.extend_from_slice(&l.price.0.to_le_bytes());
        b.extend_from_slice(&l.price.1.to_le_bytes());
        b.extend_from_slice(&l.qty.0.to_le_bytes());
        b.extend_from_slice(&l.qty.1.to_le_bytes());
        b.extend_from_slice(&l.orders.to_le_bytes());
        b.push(l.side as u8);
    }
    assert_eq!(b.len(), L2_FRAME);
    b
}

/// What every L2Depth decode arm must return for `s`.
fn l2_checksum(s: &L2Src) -> u64 {
    let mut acc = s
        .isn
        .wrapping_add(s.esn)
        .wrapping_add(l2::EventSource::Replay as u64)
        .wrapping_add(l2::IncrementType::Delta as u64);
    for l in &s.levels {
        acc = acc
            .wrapping_add(l.price.0)
            .wrapping_add(l.price.1 as u64)
            .wrapping_add(l.qty.0)
            .wrapping_add(l.qty.1 as u64)
            .wrapping_add(u64::from(l.orders))
            .wrapping_add(l.side as u64);
    }
    acc
}

struct Trade {
    ts: u64,
    price: i64,
    qty: i64,
    id: [u8; 9],
    buyer: [u8; 12],
    seller: [u8; 12],
}

struct TradesSrc {
    seq: u64,
    trades: Vec<Trade>,
}

fn padded<const N: usize>(text: &str) -> [u8; N] {
    let mut out = [b'0'; N];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

fn trades_src() -> TradesSrc {
    let trades = (0..TRADES as u64)
        .map(|i| Trade {
            ts: 1_700_000_000_000 + i,
            price: 50_000 + i as i64,
            qty: 3 + i as i64,
            id: padded(&format!("T{i}")),
            buyer: padded(&format!("B-{i}")),
            seller: padded(&format!("S-{i}")),
        })
        .collect();
    TradesSrc { seq: 99, trades }
}

fn trades_reference(s: &TradesSrc) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [8u16, 1, 721, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&s.seq.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&(TRADES as u16).to_le_bytes());
    for t in &s.trades {
        b.extend_from_slice(&t.ts.to_le_bytes());
        b.extend_from_slice(&t.price.to_le_bytes());
        b.extend_from_slice(&t.qty.to_le_bytes());
        for v in [&t.id[..], &t.buyer[..], &t.seller[..]] {
            b.extend_from_slice(&(v.len() as u16).to_le_bytes());
            b.extend_from_slice(v);
        }
    }
    b
}

/// Cheap, order-sensitive fold of a var-data slice: its length and both ends.
/// The same in every arm, and it forces the slice to be read.
#[inline(always)]
fn mix(acc: u64, v: &[u8]) -> u64 {
    acc.wrapping_add(v.len() as u64)
        .wrapping_add(u64::from(v[0]))
        .wrapping_add(u64::from(v[v.len() - 1]) << 8)
}

fn trades_checksum(s: &TradesSrc) -> u64 {
    let mut acc = s.seq;
    for t in &s.trades {
        acc = acc
            .wrapping_add(t.ts)
            .wrapping_add(t.price as u64)
            .wrapping_add(t.qty as u64);
        acc = mix(mix(mix(acc, &t.id), &t.buyer), &t.seller);
    }
    acc
}

/// One way of writing a message's group, on the checked and the unchecked tier. `$stage` is the
/// encoder after the fixed block. The arms stay out of line so each has its own symbol in the
/// assembly.
macro_rules! encode_pair {
    ($checked:ident, $unchecked:ident, $($encoder:ident)::+, $frame:ident, $fixed:expr,
     |$stage:ident, $s:ident: $src:ty| $group:expr) => {
        #[inline(never)]
        fn $checked(buf: &mut [u8], $s: &$src) -> usize {
            let $stage = $($encoder)::+::wrap_and_apply_header(buf, 0).fixed(&$fixed);
            $group.unwrap().encoded_length_with_header()
        }

        #[inline(never)]
        fn $unchecked(buf: &mut [u8], $s: &$src) -> usize {
            // A release `assert!` here would tell LLVM the frame length and delete the per-entry
            // checks the unchecked chain still carries, so the arm would not show today's code.
            debug_assert!(buf.len() >= $frame);
            // SAFETY: `encode_arm` allocates `buf` at the frame length (checked against the
            // reference), and every arm writes exactly the entries that frame holds.
            let $stage =
                unsafe { $($encoder)::+::wrap_and_apply_header_unchecked(buf, 0) }.fixed(&$fixed);
            $group.unwrap().encoded_length_with_header()
        }
    };
}

encode_pair!(
    l2_add,
    l2_add_unchecked,
    l2::L2DepthEncoder,
    L2_FRAME,
    l2_fixed(s),
    |stage, s: L2Src| stage.levels(LEVELS as u16, |g| {
        for l in &s.levels {
            g.add(|e| {
                e.level(level_composite(l));
                Ok(())
            })?;
        }
        Ok(())
    })
);
encode_pair!(
    l2_add_struct,
    l2_add_struct_unchecked,
    l2::L2DepthEncoder,
    L2_FRAME,
    l2_fixed(s),
    |stage, s: L2Src| stage.levels(LEVELS as u16, |g| {
        for e in &s.entries {
            g.add_struct(e)?;
        }
        Ok(())
    })
);
encode_pair!(
    l2_bulk_add,
    l2_bulk_add_unchecked,
    l2::L2DepthEncoder,
    L2_FRAME,
    l2_fixed(s),
    |stage, s: L2Src| stage.levels(LEVELS as u16, |g| g.bulk_add(&s.entries))
);

/// The group from an exact-size iterator over prebuilt entries.
#[inline(never)]
fn l2_levels_from(buf: &mut [u8], s: &L2Src) -> usize {
    l2::L2DepthEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&l2_fixed(s))
        .levels_from(s.entries.iter().cloned())
        .unwrap()
        .encoded_length_with_header()
}

/// The `L2DepthMessage` holder over the same entries.
#[inline(never)]
fn l2_holder(buf: &mut [u8], s: &L2Src) -> usize {
    l2::L2DepthMessage {
        fixed: l2_fixed(s),
        levels: s.entries.iter().cloned(),
    }
    .encode(buf)
    .unwrap()
}

/// The holder on the unchecked tier.
#[inline(never)]
fn l2_holder_unchecked(buf: &mut [u8], s: &L2Src) -> usize {
    debug_assert!(buf.len() >= L2_FRAME);
    // SAFETY: `encode_arm` allocates `buf` at the frame length (checked against the reference),
    // and the iterator yields exactly its `len()` entries.
    unsafe {
        l2::L2DepthMessage {
            fixed: l2_fixed(s),
            levels: s.entries.iter().cloned(),
        }
        .encode_unchecked(buf)
    }
    .unwrap()
}

/// The frame written by hand into one fixed-size array, entries from the plain
/// numbers (the floor for `add`). Written here, with no generated code.
#[inline(never)]
fn l2_handwritten(buf: &mut [u8], s: &L2Src) -> usize {
    let Some(frame) = buf.first_chunk_mut::<L2_FRAME>() else {
        return 0;
    };
    l2_head(frame, s);
    let (entries, _) = frame[30..].as_chunks_mut::<21>();
    for (e, l) in entries.iter_mut().zip(&s.levels) {
        e[0..8].copy_from_slice(&l.price.0.to_le_bytes());
        e[8] = l.price.1 as u8;
        e[9..17].copy_from_slice(&l.qty.0.to_le_bytes());
        e[17] = l.qty.1 as u8;
        e[18..20].copy_from_slice(&l.orders.to_le_bytes());
        e[20] = l.side as u8;
    }
    L2_FRAME
}

/// The same frame with the entries copied from the prebuilt values (the floor
/// for `levels_from`, `add_struct` and the holder).
#[inline(never)]
fn l2_handwritten_entries(buf: &mut [u8], s: &L2Src) -> usize {
    let Some(frame) = buf.first_chunk_mut::<L2_FRAME>() else {
        return 0;
    };
    l2_head(frame, s);
    let (entries, _) = frame[30..].as_chunks_mut::<21>();
    for (e, v) in entries.iter_mut().zip(&s.entries) {
        *e = v.level.0;
    }
    L2_FRAME
}

/// The header, the message block and the group header of the L2Depth frame.
#[inline(always)]
fn l2_head(frame: &mut [u8; L2_FRAME], s: &L2Src) {
    frame[0..2].copy_from_slice(&18u16.to_le_bytes());
    frame[2..4].copy_from_slice(&1u16.to_le_bytes());
    frame[4..6].copy_from_slice(&720u16.to_le_bytes());
    frame[6..8].copy_from_slice(&0u16.to_le_bytes());
    frame[8..16].copy_from_slice(&s.isn.to_le_bytes());
    frame[16..24].copy_from_slice(&s.esn.to_le_bytes());
    frame[24] = l2::EventSource::Replay as u8;
    frame[25] = l2::IncrementType::Delta as u8;
    frame[26..28].copy_from_slice(&21u16.to_le_bytes());
    frame[28..30].copy_from_slice(&(LEVELS as u16).to_le_bytes());
}

encode_pair!(
    trades_add,
    trades_add_unchecked,
    tr::TradesEncoder,
    TRADES_FRAME,
    tr::TradesFixedFields { seq: s.seq },
    |stage, s: TradesSrc| stage.fills(TRADES as u16, |g| {
        for t in &s.trades {
            g.add(|mut e| {
                e.ts(t.ts).price(t.price).qty(t.qty);
                e.id(&t.id)?
                    .buyer_order_id(&t.buyer)?
                    .seller_order_id(&t.seller)
            })?;
        }
        Ok(())
    })
);

/// The var-data group from an exact-size iterator and a closure per entry.
#[inline(never)]
fn trades_fills_from(buf: &mut [u8], s: &TradesSrc) -> usize {
    tr::TradesEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&tr::TradesFixedFields { seq: s.seq })
        .fills_from(&s.trades, |mut e, t| {
            e.ts(t.ts).price(t.price).qty(t.qty);
            e.id(&t.id)?
                .buyer_order_id(&t.buyer)?
                .seller_order_id(&t.seller)
        })
        .unwrap()
        .encoded_length_with_header()
}

/// The floor for `trades/encode/add` and `fills_from`: a length test per entry.
#[inline(never)]
fn trades_handwritten(buf: &mut [u8], s: &TradesSrc) -> usize {
    const ENTRY: usize = 24 + 3 * 2 + 9 + 12 + 12;
    let Some((head, mut rest)) = buf.split_first_chunk_mut::<20>() else {
        return 0;
    };
    head[0..2].copy_from_slice(&8u16.to_le_bytes());
    head[2..4].copy_from_slice(&1u16.to_le_bytes());
    head[4..6].copy_from_slice(&721u16.to_le_bytes());
    head[6..8].copy_from_slice(&0u16.to_le_bytes());
    head[8..16].copy_from_slice(&s.seq.to_le_bytes());
    head[16..18].copy_from_slice(&24u16.to_le_bytes());
    head[18..20].copy_from_slice(&(TRADES as u16).to_le_bytes());
    for t in &s.trades {
        let Some((e, tail)) = rest.split_first_chunk_mut::<ENTRY>() else {
            return 0;
        };
        e[0..8].copy_from_slice(&t.ts.to_le_bytes());
        e[8..16].copy_from_slice(&t.price.to_le_bytes());
        e[16..24].copy_from_slice(&t.qty.to_le_bytes());
        e[24..26].copy_from_slice(&9u16.to_le_bytes());
        e[26..35].copy_from_slice(&t.id);
        e[35..37].copy_from_slice(&12u16.to_le_bytes());
        e[37..49].copy_from_slice(&t.buyer);
        e[49..51].copy_from_slice(&12u16.to_le_bytes());
        e[51..63].copy_from_slice(&t.seller);
        rest = tail;
    }
    20 + s.trades.len() * ENTRY
}

/// The same trades with text whose length is known only at run time.
struct TextTradesSrc {
    seq: u64,
    trades: Vec<(u64, i64, i64, [Vec<u8>; 3])>,
}

fn text_trades_src(s: &TradesSrc) -> TextTradesSrc {
    let trades = s
        .trades
        .iter()
        .map(|t| {
            let text = [t.id.to_vec(), t.buyer.to_vec(), t.seller.to_vec()];
            (t.ts, t.price, t.qty, text)
        })
        .collect();
    TextTradesSrc { seq: s.seq, trades }
}

// ANCHOR: trades_add_text
#[inline(never)]
fn trades_add_text(buf: &mut [u8], s: &TextTradesSrc) -> usize {
    tr::TradesEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&tr::TradesFixedFields { seq: s.seq })
        .fills(TRADES as u16, |g| {
            for (ts, price, qty, [id, buyer, seller]) in &s.trades {
                g.add(|mut e| {
                    e.ts(*ts).price(*price).qty(*qty);
                    e.id(id)?.buyer_order_id(buyer)?.seller_order_id(seller)
                })?;
            }
            Ok(())
        })
        .unwrap()
        .encoded_length_with_header()
}
// ANCHOR_END: trades_add_text

/// The same entries, each as one value: one buffer test an entry.
#[inline(never)]
fn trades_add_struct_text(buf: &mut [u8], s: &TextTradesSrc) -> usize {
    tr::TradesEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&tr::TradesFixedFields { seq: s.seq })
        .fills(TRADES as u16, |g| {
            for (ts, price, qty, [id, buyer, seller]) in &s.trades {
                g.add_struct(&tr::FillsEntry {
                    ts: *ts,
                    price: *price,
                    qty: *qty,
                    id,
                    buyer_order_id: buyer,
                    seller_order_id: seller,
                })?;
            }
            Ok(())
        })
        .unwrap()
        .encoded_length_with_header()
}

/// Primitive-only group (price i64, qty i64, numOrders u32 = 20 bytes), 20 entries:
/// the shape whose field writes are plain `to_le_bytes` slice copies, not composites.
struct ObSrc {
    entries: Vec<ob::LevelsEntry>,
}

const OB_FRAME: usize = 8 + 4 + LEVELS * 20;

fn ob_src() -> ObSrc {
    let entries = (0..LEVELS as i64)
        .map(|i| ob::LevelsEntry {
            price: 100_000 + i * 7,
            qty: 1_000 + i * 13,
            num_orders: i as u32 + 1,
        })
        .collect();
    ObSrc { entries }
}

fn ob_reference(s: &ObSrc) -> Vec<u8> {
    let mut b = Vec::with_capacity(OB_FRAME);
    for v in [0u16, 1, 1, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&20u16.to_le_bytes());
    b.extend_from_slice(&(LEVELS as u16).to_le_bytes());
    for e in &s.entries {
        b.extend_from_slice(&e.price.to_le_bytes());
        b.extend_from_slice(&e.qty.to_le_bytes());
        b.extend_from_slice(&e.num_orders.to_le_bytes());
    }
    assert_eq!(b.len(), OB_FRAME);
    b
}

/// One way of writing the `BookSnapshot` group, on the checked and the unchecked tier.
macro_rules! ob_encode {
    ($checked:ident, $unchecked:ident, |$stage:ident, $s:ident| $group:expr) => {
        encode_pair!(
            $checked,
            $unchecked,
            ob::BookSnapshotEncoder,
            OB_FRAME,
            ob::BookSnapshotFixedFields {},
            |$stage, $s: ObSrc| $group
        );
    };
}

// ANCHOR: ob_add
ob_encode!(ob_add, ob_add_unchecked, |stage, s| stage.levels(
    LEVELS as u16,
    |g| {
        for l in &s.entries {
            g.add(|e| {
                e.price(l.price).qty(l.qty).num_orders(l.num_orders);
                Ok(())
            })?;
        }
        Ok(())
    }
));
// ANCHOR_END: ob_add
// The count from the source, as an application has it: the compiler cannot tell that
// the loop makes as many entries as the group declares.
ob_encode!(ob_add_counted, ob_add_counted_unchecked, |stage, s| stage
    .levels(s.entries.len() as u16, |g| {
        for l in &s.entries {
            g.add(|e| {
                e.price(l.price).qty(l.qty).num_orders(l.num_orders);
                Ok(())
            })?;
        }
        Ok(())
    }));
ob_encode!(ob_add_struct, ob_add_struct_unchecked, |stage, s| stage
    .levels(LEVELS as u16, |g| {
        for e in &s.entries {
            g.add_struct(e)?;
        }
        Ok(())
    }));
ob_encode!(ob_bulk_add, ob_bulk_add_unchecked, |stage, s| stage
    .levels(LEVELS as u16, |g| g.bulk_add(&s.entries)));
ob_encode!(ob_add_checked, ob_add_checked_unchecked, |stage, s| stage
    .levels(LEVELS as u16, |g| {
        for l in &s.entries {
            g.add_checked(|mut e| {
                e.price(l.price).qty(l.qty).num_orders(l.num_orders);
                Ok(e.complete())
            })?;
        }
        Ok(())
    }));
ob_encode!(ob_start_entry, ob_start_entry_unchecked, |stage, s| stage
    .levels(LEVELS as u16, |g| {
        for l in &s.entries {
            g.start_entry()?
                .price(l.price)
                .qty(l.qty)
                .num_orders(l.num_orders);
        }
        Ok(())
    }));
ob_encode!(ob_unknown_size, ob_unknown_size_unchecked, |stage, s| stage
    .levels_unknown_size(|g| {
        for e in &s.entries {
            g.add_struct(e)?;
        }
        Ok(())
    }));
ob_encode!(ob_levels_from, ob_levels_from_unchecked, |stage, s| stage
    .levels_from(s.entries.iter().cloned()));

#[inline(never)]
fn ob_holder(buf: &mut [u8], s: &ObSrc) -> usize {
    ob::BookSnapshotMessage {
        fixed: ob::BookSnapshotFixedFields {},
        levels: s.entries.iter().cloned(),
    }
    .encode(buf)
    .unwrap()
}

#[inline(never)]
fn ob_holder_unchecked(buf: &mut [u8], s: &ObSrc) -> usize {
    debug_assert!(buf.len() >= OB_FRAME);
    // SAFETY: `encode_arm` allocates `buf` at the frame length (checked against the reference),
    // and the iterator yields exactly its `len()` entries.
    unsafe {
        ob::BookSnapshotMessage {
            fixed: ob::BookSnapshotFixedFields {},
            levels: s.entries.iter().cloned(),
        }
        .encode_unchecked(buf)
    }
    .unwrap()
}

/// The floor for every `ob/encode` arm: one length test for the frame, the count from the source.
#[inline(never)]
fn ob_handwritten(buf: &mut [u8], s: &ObSrc) -> usize {
    let len = 12 + s.entries.len() * 20;
    let Some((head, body)) = buf
        .get_mut(..len)
        .and_then(|b| b.split_first_chunk_mut::<12>())
    else {
        return 0;
    };
    head[0..2].copy_from_slice(&0u16.to_le_bytes());
    head[2..4].copy_from_slice(&1u16.to_le_bytes());
    head[4..6].copy_from_slice(&1u16.to_le_bytes());
    head[6..8].copy_from_slice(&0u16.to_le_bytes());
    head[8..10].copy_from_slice(&20u16.to_le_bytes());
    head[10..12].copy_from_slice(&(s.entries.len() as u16).to_le_bytes());
    for (e, l) in body.as_chunks_mut::<20>().0.iter_mut().zip(&s.entries) {
        e[0..8].copy_from_slice(&l.price.to_le_bytes());
        e[8..16].copy_from_slice(&l.qty.to_le_bytes());
        e[16..20].copy_from_slice(&l.num_orders.to_le_bytes());
    }
    len
}

/// sbe-tool's generated encoder in its documented order: wrap the body, header, then the group.
#[inline(never)]
fn ob_sbe_tool(buf: &mut [u8], s: &ObSrc) -> usize {
    use tool::book_snapshot_codec::encoder::{BookSnapshotEncoder, LevelsEncoder};
    let book = BookSnapshotEncoder::default().wrap(tool::WriteBuf::new(buf), 8);
    let book = book.header(0).parent().unwrap();
    let mut levels = book.levels_encoder(LEVELS as u16, LevelsEncoder::default());
    for l in &s.entries {
        levels.advance().unwrap();
        levels.price(l.price).qty(l.qty).num_orders(l.num_orders);
    }
    tool::Encoder::get_limit(&levels.parent().unwrap())
}

/// `BookTicker` source: a fixed block and one var-data symbol.
struct TickerSrc {
    fixed: bt::BookTickerFixedFields,
    symbol: Vec<u8>,
}

fn ticker_src() -> TickerSrc {
    TickerSrc {
        fixed: bt::BookTickerFixedFields {
            book_update_id: 7_000_001,
            bid_price: 6_500_012,
            bid_qty: 3,
            ask_price: 6_500_013,
            ask_qty: 9,
            price_exponent: -2,
            qty_exponent: -4,
        },
        symbol: TICKER_SYMBOL.to_vec(),
    }
}

#[inline(never)]
fn ticker_fixed(buf: &mut [u8], s: &TickerSrc) -> usize {
    bt::BookTickerEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&s.fixed)
        .symbol(&s.symbol)
        .unwrap()
        .encoded_length_with_header()
}

#[inline(never)]
fn ticker_fixed_unchecked(buf: &mut [u8], s: &TickerSrc) -> usize {
    debug_assert!(buf.len() >= 8 + 42 + 2 + s.symbol.len());
    // SAFETY: `encode_arm` allocates `buf` at the frame length (checked against the reference).
    unsafe { bt::BookTickerEncoder::wrap_and_apply_header_unchecked(buf, 0) }
        .fixed(&s.fixed)
        .symbol(&s.symbol)
        .unwrap()
        .encoded_length_with_header()
}

#[inline(never)]
fn ticker_holder(buf: &mut [u8], s: &TickerSrc) -> usize {
    bt::BookTickerMessage {
        fixed: s.fixed.clone(),
        symbol: &s.symbol[..],
    }
    .encode(buf)
    .unwrap()
}

#[inline(never)]
fn ticker_holder_unchecked(buf: &mut [u8], s: &TickerSrc) -> usize {
    debug_assert!(buf.len() >= 8 + 42 + 2 + s.symbol.len());
    // SAFETY: `encode_arm` allocates `buf` at the frame length (checked against the reference).
    unsafe {
        bt::BookTickerMessage {
            fixed: s.fixed.clone(),
            symbol: &s.symbol[..],
        }
        .encode_unchecked(buf)
    }
    .unwrap()
}

/// The floor for the `ticker/encode` arms.
#[inline(never)]
fn ticker_handwritten(buf: &mut [u8], s: &TickerSrc) -> usize {
    let len = 52 + s.symbol.len();
    let Some((head, symbol)) = buf
        .get_mut(..len)
        .and_then(|b| b.split_first_chunk_mut::<52>())
    else {
        return 0;
    };
    head[0..2].copy_from_slice(&42u16.to_le_bytes());
    head[2..4].copy_from_slice(&1u16.to_le_bytes());
    head[4..6].copy_from_slice(&722u16.to_le_bytes());
    head[6..8].copy_from_slice(&0u16.to_le_bytes());
    head[8..16].copy_from_slice(&s.fixed.book_update_id.to_le_bytes());
    head[16..24].copy_from_slice(&s.fixed.bid_price.to_le_bytes());
    head[24..32].copy_from_slice(&s.fixed.bid_qty.to_le_bytes());
    head[32..40].copy_from_slice(&s.fixed.ask_price.to_le_bytes());
    head[40..48].copy_from_slice(&s.fixed.ask_qty.to_le_bytes());
    head[48] = s.fixed.price_exponent as u8;
    head[49] = s.fixed.qty_exponent as u8;
    head[50..52].copy_from_slice(&(s.symbol.len() as u16).to_le_bytes());
    symbol.copy_from_slice(&s.symbol);
    len
}

#[inline(always)]
fn l2_level_sum(acc: u64, l: &l2::L2PriceLevelDecoder<'_>) -> u64 {
    acc.wrapping_add(l.price().mantissa())
        .wrapping_add(l.price().exponent() as u64)
        .wrapping_add(l.qty().mantissa())
        .wrapping_add(l.qty().exponent() as u64)
        .wrapping_add(u64::from(l.no_of_orders().unwrap_or(0)))
        .wrapping_add(l.side() as u64)
}

/// `try_decode`, every fixed field, then the `into_levels` chain.
#[inline(never)]
fn l2_decode_into_chain(buf: &[u8]) -> u64 {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap();
    let mut acc = d
        .isn()
        .wrapping_add(d.esn().unwrap_or(0))
        .wrapping_add(d.event_source() as u64)
        .wrapping_add(d.increment_type() as u64);
    let mut it = d.into_levels().unwrap();
    for e in &mut it {
        acc = l2_level_sum(acc, &e.level());
    }
    let _ = black_box(it.finish().unwrap());
    acc
}

/// `try_decode`, every fixed field, then the random-access `levels()` iterator.
#[inline(never)]
fn l2_decode_random(buf: &[u8]) -> u64 {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap();
    let mut acc = d
        .isn()
        .wrapping_add(d.esn().unwrap_or(0))
        .wrapping_add(d.event_source() as u64)
        .wrapping_add(d.increment_type() as u64);
    for e in d.levels().unwrap() {
        acc = l2_level_sum(acc, &e.level());
    }
    acc
}

/// The same reads through the memoised decoder.
#[inline(never)]
fn l2_decode_memoized(buf: &[u8]) -> u64 {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap().memoized();
    let mut acc = d
        .isn()
        .wrapping_add(d.esn().unwrap_or(0))
        .wrapping_add(d.event_source() as u64)
        .wrapping_add(d.increment_type() as u64);
    for e in d.levels().unwrap() {
        acc = l2_level_sum(acc, &e.level());
    }
    acc
}

/// Unchecked decode, then the random-access reads of `l2_decode_random`.
#[inline(never)]
fn l2_decode_unchecked(buf: &[u8]) -> u64 {
    debug_assert!(buf.len() >= L2_FRAME);
    // SAFETY: `decode_arm` passes a complete L2Depth frame (checked against the reference).
    let d = unsafe { l2::L2DepthDecoder::decode_unchecked(buf, 0) };
    let mut acc = d
        .isn()
        .wrapping_add(d.esn().unwrap_or(0))
        .wrapping_add(d.event_source() as u64)
        .wrapping_add(d.increment_type() as u64);
    for e in d.levels().unwrap() {
        acc = l2_level_sum(acc, &e.level());
    }
    acc
}

/// The floor for the `l2/decode` checksum arms: the header's ids and one length test, then
/// fixed-size chunks.
#[inline(never)]
fn l2_decode_handwritten(buf: &[u8]) -> u64 {
    let (head, body) = buf.split_first_chunk::<30>().unwrap();
    assert_eq!(head[0..8], [18, 0, 1, 0, 208, 2, 0, 0]);
    let n = usize::from(u16::from_le_bytes([head[28], head[29]]));
    let mut acc = u64::from_le_bytes(head[8..16].try_into().unwrap())
        .wrapping_add(u64::from_le_bytes(head[16..24].try_into().unwrap()))
        .wrapping_add(u64::from(head[24]))
        .wrapping_add(u64::from(head[25]));
    for e in body[..n * 21].as_chunks::<21>().0 {
        acc = acc
            .wrapping_add(u64::from_le_bytes(e[0..8].try_into().unwrap()))
            .wrapping_add(e[8] as i8 as u64)
            .wrapping_add(u64::from_le_bytes(e[9..17].try_into().unwrap()))
            .wrapping_add(e[17] as i8 as u64)
            .wrapping_add(u64::from(u16::from_le_bytes([e[18], e[19]])))
            .wrapping_add(u64::from(e[20]));
    }
    acc
}

fn ob_checksum(s: &ObSrc) -> u64 {
    s.entries
        .iter()
        .fold(0, |acc, e| ob_sum(acc, e.price, e.qty, e.num_orders))
}

#[inline(always)]
fn ob_sum(acc: u64, price: i64, qty: i64, num_orders: u32) -> u64 {
    acc.wrapping_add(price as u64)
        .wrapping_add(qty as u64)
        .wrapping_add(u64::from(num_orders))
}

// ANCHOR: ob_decode_random
#[inline(never)]
fn ob_decode_random(buf: &[u8]) -> u64 {
    let d = ob::BookSnapshotDecoder::try_decode(buf, 0).unwrap();
    let mut acc = 0;
    for e in d.levels().unwrap() {
        acc = ob_sum(acc, e.price(), e.qty(), e.num_orders());
    }
    acc
}
// ANCHOR_END: ob_decode_random

#[inline(never)]
fn ob_decode_into_chain(buf: &[u8]) -> u64 {
    let d = ob::BookSnapshotDecoder::try_decode(buf, 0).unwrap();
    let mut acc = 0;
    let mut it = d.into_levels().unwrap();
    for e in &mut it {
        acc = ob_sum(acc, e.price(), e.qty(), e.num_orders());
    }
    let _ = black_box(it.finish().unwrap());
    acc
}

#[inline(never)]
fn ob_decode_unchecked(buf: &[u8]) -> u64 {
    debug_assert!(buf.len() >= OB_FRAME);
    // SAFETY: `decode_arm` passes a complete BookSnapshot frame (checked against the reference).
    let d = unsafe { ob::BookSnapshotDecoder::decode_unchecked(buf, 0) };
    let mut acc = 0;
    for e in d.levels().unwrap() {
        acc = ob_sum(acc, e.price(), e.qty(), e.num_orders());
    }
    acc
}

/// The floor for the `ob/decode` checksum arms.
#[inline(never)]
fn ob_decode_handwritten(buf: &[u8]) -> u64 {
    let (head, body) = buf.split_first_chunk::<12>().unwrap();
    assert_eq!(head[0..8], [0, 0, 1, 0, 1, 0, 0, 0]);
    let n = usize::from(u16::from_le_bytes([head[10], head[11]]));
    let mut acc = 0;
    for e in body[..n * 20].as_chunks::<20>().0 {
        acc = ob_sum(
            acc,
            i64::from_le_bytes(e[0..8].try_into().unwrap()),
            i64::from_le_bytes(e[8..16].try_into().unwrap()),
            u32::from_le_bytes(e[16..20].try_into().unwrap()),
        );
    }
    acc
}

/// sbe-tool's generated decoder: header, then the group.
#[inline(never)]
fn ob_decode_sbe_tool(buf: &[u8]) -> u64 {
    use tool::book_snapshot_codec::decoder::BookSnapshotDecoder;
    use tool::message_header_codec::decoder::MessageHeaderDecoder;
    let header = MessageHeaderDecoder::default().wrap(tool::ReadBuf::new(buf), 0);
    let mut levels = BookSnapshotDecoder::default()
        .header(header, 0)
        .levels_decoder();
    let mut acc = 0;
    while levels.advance().unwrap().is_some() {
        acc = ob_sum(acc, levels.price(), levels.qty(), levels.num_orders());
    }
    acc
}

// ANCHOR: ob_bulk_decode
/// Every primitive-group entry into a caller-owned `Vec`.
#[inline(never)]
fn ob_bulk_decode(buf: &[u8], dst: &mut Vec<ob::LevelsEntry>) -> usize {
    ob::BookSnapshotDecoder::try_decode(buf, 0)
        .unwrap()
        .levels()
        .unwrap()
        .bulk_decode_into(dst)
        .unwrap()
}
// ANCHOR_END: ob_bulk_decode

/// The floor for `ob_bulk_decode`: one length test, then fixed-size chunks.
#[inline(never)]
fn ob_bulk_handwritten(buf: &[u8], dst: &mut Vec<ob::LevelsEntry>) -> usize {
    let n = usize::from(u16::from_le_bytes([buf[10], buf[11]]));
    let (entries, _) = buf[12..12 + n * 20].as_chunks::<20>();
    dst.clear();
    dst.extend(entries.iter().map(|e| ob::LevelsEntry {
        price: i64::from_le_bytes(e[0..8].try_into().unwrap()),
        qty: i64::from_le_bytes(e[8..16].try_into().unwrap()),
        num_orders: u32::from_le_bytes(e[16..20].try_into().unwrap()),
    }));
    n
}

/// The same entries pushed one by one from the iterator's accessors.
#[inline(never)]
fn ob_collect(buf: &[u8], dst: &mut Vec<ob::LevelsEntry>) -> usize {
    let d = ob::BookSnapshotDecoder::try_decode(buf, 0).unwrap();
    dst.clear();
    dst.extend(d.levels().unwrap().map(|e| ob::LevelsEntry {
        price: e.price(),
        qty: e.qty(),
        num_orders: e.num_orders(),
    }));
    dst.len()
}

/// Every composite-group entry into a caller-owned `Vec`.
#[inline(never)]
fn l2_bulk_decode(buf: &[u8], dst: &mut Vec<l2::LevelsEntry>) -> usize {
    l2::L2DepthDecoder::try_decode(buf, 0)
        .unwrap()
        .levels()
        .unwrap()
        .bulk_decode_into(dst)
        .unwrap()
}

/// `try_decode`, `seq`, then the `into_fills` chain with `into_*` var-data reads.
#[inline(never)]
fn trades_decode_into_chain(buf: &[u8]) -> u64 {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap();
    let mut acc = d.seq();
    let done = d
        .into_fills(|e| -> Result<_, tr::sbe_rt::DecodeError> {
            acc = acc
                .wrapping_add(e.ts())
                .wrapping_add(e.price() as u64)
                .wrapping_add(e.qty() as u64);
            let (id, after) = e.into_id()?;
            let (buyer, after) = after.into_buyer_order_id()?;
            let (seller, complete) = after.into_seller_order_id()?;
            acc = mix(mix(mix(acc, id), buyer), seller);
            Ok(complete)
        })
        .unwrap();
    let _ = black_box(done);
    acc
}

/// Unchecked decode, then the reads of `trades_decode_accessors`.
#[inline(never)]
fn trades_decode_unchecked(buf: &[u8]) -> u64 {
    debug_assert!(buf.len() >= TRADES_FRAME);
    // SAFETY: `decode_arm` passes a complete Trades frame (checked against the reference).
    let d = unsafe { tr::TradesDecoder::decode_unchecked(buf, 0) };
    let mut acc = d.seq();
    for e in d.fills().unwrap() {
        acc = trades_entry_sum(acc, &e.unwrap());
    }
    acc
}

/// The floor for the `trades/decode` arms: each length is read once and tested once.
#[inline(never)]
fn trades_decode_handwritten(buf: &[u8]) -> u64 {
    #[inline(always)]
    fn text(buf: &[u8]) -> (&[u8], &[u8]) {
        let (len, rest) = buf.split_first_chunk::<2>().unwrap();
        rest.split_at(usize::from(u16::from_le_bytes(*len)))
    }
    let (head, mut rest) = buf.split_first_chunk::<20>().unwrap();
    assert_eq!(head[0..8], [8, 0, 1, 0, 209, 2, 0, 0]);
    let mut acc = u64::from_le_bytes(head[8..16].try_into().unwrap());
    for _ in 0..u16::from_le_bytes([head[18], head[19]]) {
        let (e, tail) = rest.split_first_chunk::<24>().unwrap();
        let (id, tail) = text(tail);
        let (buyer, tail) = text(tail);
        let (seller, tail) = text(tail);
        acc = acc
            .wrapping_add(u64::from_le_bytes(e[0..8].try_into().unwrap()))
            .wrapping_add(u64::from_le_bytes(e[8..16].try_into().unwrap()))
            .wrapping_add(u64::from_le_bytes(e[16..24].try_into().unwrap()));
        acc = mix(mix(mix(acc, id), buyer), seller);
        rest = tail;
    }
    acc
}

#[inline(always)]
fn trades_entry_sum(acc: u64, e: &tr::FillsEntryDecoder<'_>) -> u64 {
    let acc = acc
        .wrapping_add(e.ts())
        .wrapping_add(e.price() as u64)
        .wrapping_add(e.qty() as u64);
    mix(
        mix(mix(acc, e.id().unwrap()), e.buyer_order_id().unwrap()),
        e.seller_order_id().unwrap(),
    )
}

// ANCHOR: trades_decode_accessors
/// Random-access var-data accessors: each call finds its field again.
#[inline(never)]
fn trades_decode_accessors(buf: &[u8]) -> u64 {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap();
    let mut acc = d.seq();
    for e in d.fills().unwrap() {
        acc = trades_entry_sum(acc, &e.unwrap());
    }
    acc
}
// ANCHOR_END: trades_decode_accessors

/// The same accessors behind the memoised decoder (entries are not memoised).
#[inline(never)]
fn trades_decode_memoized(buf: &[u8]) -> u64 {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap().memoized();
    let mut acc = d.seq();
    for e in d.fills().unwrap() {
        acc = trades_entry_sum(acc, &e.unwrap());
    }
    acc
}

// Shared-handler arms follow a real consumer: decode once, then hand the decoder to four
// `#[inline(never)]` readers. The `into_*` chain consumes the decoder and cannot be
// shared, so on the `into_chain` lane each handler decodes the frame itself.

/// Trades handler results, in order: last price, volume, seller-id fold, trade-id fold.
type FourResults = [u64; 4];

fn trades_shared_expected(s: &TradesSrc) -> FourResults {
    let last = s.trades.last().map_or(0, |t| t.price as u64);
    let volume = s
        .trades
        .iter()
        .fold(0u64, |a, t| a.wrapping_add(t.qty as u64));
    let sellers = s.trades.iter().fold(0u64, |a, t| mix(a, &t.seller));
    let ids = s.trades.iter().fold(0u64, |a, t| mix(a, &t.id));
    [last, volume, sellers, ids]
}

macro_rules! trades_handlers {
    ($ty:ty, $last:ident, $volume:ident, $sellers:ident, $ids:ident) => {
        #[inline(never)]
        fn $last(d: &$ty) -> u64 {
            let mut last = 0;
            for e in d.fills().unwrap() {
                last = e.unwrap().price() as u64;
            }
            last
        }
        #[inline(never)]
        fn $volume(d: &$ty) -> u64 {
            let mut v = 0u64;
            for e in d.fills().unwrap() {
                v = v.wrapping_add(e.unwrap().qty() as u64);
            }
            v
        }
        #[inline(never)]
        fn $sellers(d: &$ty) -> u64 {
            let mut a = 0u64;
            for e in d.fills().unwrap() {
                a = mix(a, e.unwrap().seller_order_id().unwrap());
            }
            a
        }
        #[inline(never)]
        fn $ids(d: &$ty) -> u64 {
            let mut a = 0u64;
            for e in d.fills().unwrap() {
                a = mix(a, e.unwrap().id().unwrap());
            }
            a
        }
    };
}

trades_handlers!(
    tr::TradesDecoder<'_>,
    tr_last_ra,
    tr_volume_ra,
    tr_sellers_ra,
    tr_ids_ra
);
trades_handlers!(
    tr::TradesMemoizedDecoder<'_>,
    tr_last_mz,
    tr_volume_mz,
    tr_sellers_mz,
    tr_ids_mz
);

// ANCHOR: trades_shared_random
#[inline(never)]
fn trades_shared_random(buf: &[u8]) -> FourResults {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap();
    [
        tr_last_ra(&d),
        tr_volume_ra(&d),
        tr_sellers_ra(&d),
        tr_ids_ra(&d),
    ]
}
// ANCHOR_END: trades_shared_random

#[inline(never)]
fn trades_shared_memoized(buf: &[u8]) -> FourResults {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap().memoized();
    [
        tr_last_mz(&d),
        tr_volume_mz(&d),
        tr_sellers_mz(&d),
        tr_ids_mz(&d),
    ]
}

/// Decode `buf` and walk every entry through the `into_*` chain; `f` gets
/// `(price, qty, id, seller)` of each entry. Shared by the `into_chain` handlers.
#[inline(always)]
fn trades_into_walk(buf: &[u8], mut f: impl FnMut(i64, i64, &[u8], &[u8])) {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap();
    let done = d
        .into_fills(|e| -> Result<_, tr::sbe_rt::DecodeError> {
            let (price, qty) = (e.price(), e.qty());
            let (id, after) = e.into_id()?;
            let (_buyer, after) = after.into_buyer_order_id()?;
            let (seller, complete) = after.into_seller_order_id()?;
            f(price, qty, id, seller);
            Ok(complete)
        })
        .unwrap();
    let _ = black_box(done);
}

#[inline(never)]
fn tr_last_into(buf: &[u8]) -> u64 {
    let mut last = 0;
    trades_into_walk(buf, |p, _, _, _| last = p as u64);
    last
}

#[inline(never)]
fn tr_volume_into(buf: &[u8]) -> u64 {
    let mut v = 0u64;
    trades_into_walk(buf, |_, q, _, _| v = v.wrapping_add(q as u64));
    v
}

#[inline(never)]
fn tr_sellers_into(buf: &[u8]) -> u64 {
    let mut a = 0u64;
    trades_into_walk(buf, |_, _, _, s| a = mix(a, s));
    a
}

#[inline(never)]
fn tr_ids_into(buf: &[u8]) -> u64 {
    let mut a = 0u64;
    trades_into_walk(buf, |_, _, id, _| a = mix(a, id));
    a
}

#[inline(never)]
fn trades_shared_into(buf: &[u8]) -> FourResults {
    [
        tr_last_into(buf),
        tr_volume_into(buf),
        tr_sellers_into(buf),
        tr_ids_into(buf),
    ]
}

/// One pass, all four handlers' work.
#[inline(never)]
fn trades_shared_ordered(buf: &[u8]) -> FourResults {
    let d = tr::TradesDecoder::try_decode(buf, 0).unwrap();
    let (mut last, mut volume, mut sellers, mut ids) = (0u64, 0u64, 0u64, 0u64);
    let done = d
        .ordered()
        .fills(|e, _| -> Result<_, tr::sbe_rt::DecodeError> {
            let (price, qty) = (e.price(), e.qty());
            let (id, after) = e.into_id()?;
            let (_buyer, after) = after.into_buyer_order_id()?;
            let (seller, complete) = after.into_seller_order_id()?;
            last = price as u64;
            volume = volume.wrapping_add(qty as u64);
            sellers = mix(sellers, seller);
            ids = mix(ids, id);
            Ok(complete)
        })
        .unwrap();
    let _ = black_box(done);
    [last, volume, sellers, ids]
}

fn l2_shared_expected(s: &L2Src) -> FourResults {
    let level = |l: &Level| {
        l.price
            .0
            .wrapping_add(l.price.1 as u64)
            .wrapping_add(l.qty.0)
            .wrapping_add(l.qty.1 as u64)
            .wrapping_add(u64::from(l.orders))
            .wrapping_add(l.side as u64)
    };
    let header = s
        .isn
        .wrapping_add(s.esn)
        .wrapping_add(l2::EventSource::Replay as u64)
        .wrapping_add(l2::IncrementType::Delta as u64);
    let top = header
        .wrapping_add(level(&s.levels[0]))
        .wrapping_add(level(&s.levels[1]));
    let total = s.levels.iter().fold(0u64, |a, l| {
        a.wrapping_add(l.qty.0).wrapping_add(l.qty.1 as u64)
    });
    let bids = s
        .levels
        .iter()
        .filter(|l| l.side as u64 == l2::Side::Bid as u64)
        .count() as u64;
    [top, level(&s.levels[10]), total, bids]
}

#[inline(always)]
fn l2_qty_sum(acc: u64, l: &l2::L2PriceLevelDecoder<'_>) -> u64 {
    acc.wrapping_add(l.qty().mantissa())
        .wrapping_add(l.qty().exponent() as u64)
}

macro_rules! l2_handlers {
    ($ty:ty, $top:ident, $l10:ident, $total:ident, $bids:ident) => {
        #[inline(never)]
        fn $top(d: &$ty) -> u64 {
            let acc = d
                .isn()
                .wrapping_add(d.esn().unwrap_or(0))
                .wrapping_add(d.event_source() as u64)
                .wrapping_add(d.increment_type() as u64);
            let levels = d.levels().unwrap();
            let acc = l2_level_sum(acc, &levels.entry_at(0).unwrap().level());
            l2_level_sum(acc, &levels.entry_at(1).unwrap().level())
        }
        #[inline(never)]
        fn $l10(d: &$ty) -> u64 {
            l2_level_sum(0, &d.levels().unwrap().entry_at(10).unwrap().level())
        }
        #[inline(never)]
        fn $total(d: &$ty) -> u64 {
            let mut acc = 0u64;
            for e in d.levels().unwrap() {
                acc = l2_qty_sum(acc, &e.level());
            }
            acc
        }
        #[inline(never)]
        fn $bids(d: &$ty) -> u64 {
            let mut n = 0u64;
            for e in d.levels().unwrap() {
                n += u64::from(e.level().side() as u64 == l2::Side::Bid as u64);
            }
            n
        }
    };
}

l2_handlers!(
    l2::L2DepthDecoder<'_>,
    l2_top_ra,
    l2_l10_ra,
    l2_total_ra,
    l2_bids_ra
);
l2_handlers!(
    l2::L2DepthMemoizedDecoder<'_>,
    l2_top_mz,
    l2_l10_mz,
    l2_total_mz,
    l2_bids_mz
);

#[inline(never)]
fn l2_shared_random(buf: &[u8]) -> FourResults {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap();
    [
        l2_top_ra(&d),
        l2_l10_ra(&d),
        l2_total_ra(&d),
        l2_bids_ra(&d),
    ]
}

#[inline(never)]
fn l2_shared_memoized(buf: &[u8]) -> FourResults {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap().memoized();
    [
        l2_top_mz(&d),
        l2_l10_mz(&d),
        l2_total_mz(&d),
        l2_bids_mz(&d),
    ]
}

#[inline(always)]
fn l2_into_levels(buf: &[u8]) -> (u64, l2::LevelsDecoderIter<'_>) {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap();
    let header = d
        .isn()
        .wrapping_add(d.esn().unwrap_or(0))
        .wrapping_add(d.event_source() as u64)
        .wrapping_add(d.increment_type() as u64);
    (header, d.into_levels().unwrap())
}

#[inline(never)]
fn l2_top_into(buf: &[u8]) -> u64 {
    let (mut acc, mut it) = l2_into_levels(buf);
    for e in (&mut it).take(2) {
        acc = l2_level_sum(acc, &e.level());
    }
    acc
}

#[inline(never)]
fn l2_l10_into(buf: &[u8]) -> u64 {
    let (_, mut it) = l2_into_levels(buf);
    l2_level_sum(0, &(&mut it).nth(10).unwrap().level())
}

#[inline(never)]
fn l2_total_into(buf: &[u8]) -> u64 {
    let (_, mut it) = l2_into_levels(buf);
    let mut acc = 0u64;
    for e in &mut it {
        acc = l2_qty_sum(acc, &e.level());
    }
    acc
}

#[inline(never)]
fn l2_bids_into(buf: &[u8]) -> u64 {
    let (_, mut it) = l2_into_levels(buf);
    let mut n = 0u64;
    for e in &mut it {
        n += u64::from(e.level().side() as u64 == l2::Side::Bid as u64);
    }
    n
}

#[inline(never)]
fn l2_shared_into(buf: &[u8]) -> FourResults {
    [
        l2_top_into(buf),
        l2_l10_into(buf),
        l2_total_into(buf),
        l2_bids_into(buf),
    ]
}

/// One pass, all four handlers' work.
#[inline(never)]
fn l2_shared_ordered(buf: &[u8]) -> FourResults {
    let d = l2::L2DepthDecoder::try_decode(buf, 0).unwrap();
    let mut top = d
        .isn()
        .wrapping_add(d.esn().unwrap_or(0))
        .wrapping_add(d.event_source() as u64)
        .wrapping_add(d.increment_type() as u64);
    let (mut l10, mut total, mut bids) = (0u64, 0u64, 0u64);
    let done = d
        .ordered()
        .levels(|e, info| {
            let l = e.level();
            if info.index < 2 {
                top = l2_level_sum(top, &l);
            }
            if info.index == 10 {
                l10 = l2_level_sum(0, &l);
            }
            total = l2_qty_sum(total, &l);
            bids += u64::from(l.side() as u64 == l2::Side::Bid as u64);
            Ok(())
        })
        .unwrap();
    let _ = black_box(done);
    [top, l10, total, bids]
}

trait Runner {
    /// Run one arm. `op` is one operation and returns a value to keep alive.
    fn arm<F: FnMut() -> u64>(&mut self, name: &str, op: F);
}

/// Encode arm: bytes must equal `reference` before any timing.
///
/// Not inlined, nor are the other arm helpers below: in the one large function of all arms, a
/// change to any arm can move a spill into another's loop and add an instruction to its count.
#[inline(never)]
fn encode_arm<R: Runner, S>(
    r: &mut R,
    name: &str,
    src: &S,
    reference: &[u8],
    encode: fn(&mut [u8], &S) -> usize,
) {
    let mut buf = vec![0xAAu8; reference.len()];
    let len = encode(&mut buf, src);
    assert_eq!(len, reference.len(), "{name}: length");
    assert_eq!(
        buf, reference,
        "{name}: bytes differ from the hand-written frame"
    );
    r.arm(name, || {
        let len = encode(black_box(&mut buf), black_box(src));
        black_box(&buf[..len]);
        len as u64
    });
}

/// Decode arm: checksum must equal `expected` before any timing.
fn decode_arm<R: Runner>(
    r: &mut R,
    name: &str,
    frame: &[u8],
    expected: u64,
    decode: fn(&[u8]) -> u64,
) {
    assert_eq!(decode(frame), expected, "{name}: checksum");
    r.arm(name, || decode(black_box(frame)));
}

/// What a generated `*_as_str` getter does with a 16-byte text field.
#[inline(never)]
fn read_text16(field: &[u8; 16], ascii: bool) -> &str {
    tr::sbe_rt::decode_fixed_text("symbol", field, ascii).unwrap()
}

/// What a generated `*_str` setter does with a 16-byte text field.
#[inline(never)]
fn write_text16(slot: &mut [u8; 16], text: &str) {
    *slot = tr::sbe_rt::encode_fixed_text("symbol", text, true).unwrap();
}

/// 256 messages whose text lengths come in an order a branch predictor cannot learn.
fn random_texts(lengths: std::ops::RangeInclusive<usize>) -> Vec<TextTradesSrc> {
    let mut x = 0x9E37_79B9_7F4A_7C15_u64;
    let span = lengths.end() - lengths.start() + 1;
    let mut text = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        vec![b'a' + (x % 26) as u8; lengths.start() + (x >> 32) as usize % span]
    };
    (0..256)
        .map(|seq| TextTradesSrc {
            seq,
            trades: (0..TRADES as u64)
                .map(|i| (i, 5, 6, [text(), text(), text()]))
                .collect(),
        })
        .collect()
}

/// One message of `random_texts` per operation. The decoded text must equal the source
/// before timing.
fn random_text_arm<R: Runner>(r: &mut R, name: &str, lengths: std::ops::RangeInclusive<usize>) {
    let mut buf = vec![0u8; 8 + 8 + 4 + TRADES * (24 + 3 * (2 + lengths.end()))];
    // A fixed count: the timed loop then picks a message without a division or a bounds
    // test, whose registers, and so instruction count, moved with unrelated code.
    let messages: Box<[TextTradesSrc; 256]> = random_texts(lengths).try_into().ok().unwrap();
    for m in messages.iter() {
        let len = trades_add_text(&mut buf, m);
        let d = tr::TradesDecoder::try_decode(&buf[..len], 0).unwrap();
        for (e, (_, _, _, [id, buyer, seller])) in d.fills().unwrap().zip(&m.trades) {
            let e = e.unwrap();
            assert_eq!(e.id().unwrap(), id);
            assert_eq!(e.buyer_order_id().unwrap(), buyer);
            assert_eq!(e.seller_order_id().unwrap(), seller);
        }
    }
    let mut i = 0;
    r.arm(name, || {
        i = (i + 1) % messages.len();
        let len = trades_add_text(black_box(&mut buf), black_box(&messages[i]));
        black_box(&buf[..len]);
        len as u64
    });
}

/// Names of 3 to 12 bytes in a 16-byte zero-padded field: `*_str` writes, `*_as_str` reads.
#[inline(never)]
fn fixed_text_arms<R: Runner>(r: &mut R) {
    let messages = random_texts(3..=12);
    let texts: Vec<&str> = messages
        .iter()
        .map(|m| std::str::from_utf8(&m.trades[0].3[0]).unwrap())
        .collect();
    let fields: Vec<[u8; 16]> = texts
        .iter()
        .map(|t| tr::sbe_rt::encode_fixed_text("symbol", t, true).unwrap())
        .collect();
    for (field, text) in fields.iter().zip(&texts) {
        assert_eq!(read_text16(field, true), *text);
        assert_eq!(read_text16(field, false), *text);
        assert!(field[text.len()..].iter().all(|b| *b == 0));
        let mut slot = [0xAA; 16];
        write_text16(&mut slot, text);
        assert_eq!(slot, *field);
    }
    let mut i = 0;
    r.arm("text/fixed16/read_ascii", || {
        i = (i + 1) % fields.len();
        read_text16(black_box(&fields[i]), true).len() as u64
    });
    r.arm("text/fixed16/read_utf8", || {
        i = (i + 1) % fields.len();
        read_text16(black_box(&fields[i]), false).len() as u64
    });
    fixed_text_write_arm(r, &texts);
}

#[inline(never)]
fn fixed_text_write_arm<R: Runner>(r: &mut R, texts: &[&str]) {
    let mut slot = [0u8; 16];
    let mut i = 0;
    r.arm("text/fixed16/write_ascii", || {
        i = (i + 1) % texts.len();
        write_text16(black_box(&mut slot), black_box(texts[i]));
        black_box(&slot);
        slot.len() as u64
    });
}

/// Bulk decode arm: the entries must equal `expected` before any timing.
#[inline(never)]
fn bulk_arm<R: Runner, T: PartialEq + std::fmt::Debug>(
    r: &mut R,
    name: &str,
    frame: &[u8],
    expected: &[T],
    decode: fn(&[u8], &mut Vec<T>) -> usize,
) {
    let mut dst = Vec::new();
    assert_eq!(decode(frame, &mut dst), expected.len(), "{name}: count");
    assert_eq!(dst, expected, "{name}: entries");
    r.arm(name, || {
        let n = decode(black_box(frame), black_box(&mut dst));
        black_box(&dst[..]);
        n as u64
    });
}

const TICKER_SYMBOL: &[u8] = b"BTCUSDT";

/// The frame written with plain slice writes; the values are `[id, bid, bid qty, ask, ask qty]`.
fn ticker_reference() -> (Vec<u8>, u64) {
    let v: [i64; 5] = [7_000_001, 6_500_012, 3, 6_500_013, 9];
    let mut b = Vec::new();
    for h in [42u16, 1, 722, 0] {
        b.extend_from_slice(&h.to_le_bytes());
    }
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b.extend_from_slice(&[(-2i8) as u8, (-4i8) as u8]);
    b.extend_from_slice(&(TICKER_SYMBOL.len() as u16).to_le_bytes());
    b.extend_from_slice(TICKER_SYMBOL);
    let sum = v
        .iter()
        .fold(0u64, |a, x| a.wrapping_add(*x as u64))
        .wrapping_add((-2i64) as u64)
        .wrapping_add((-4i64) as u64);
    (b, mix(sum, TICKER_SYMBOL))
}

#[inline(always)]
fn ticker_sum(d: &bt::BookTickerDecoder<'_>) -> u64 {
    let acc = (d.book_update_id() as u64)
        .wrapping_add(d.bid_price() as u64)
        .wrapping_add(d.bid_qty() as u64)
        .wrapping_add(d.ask_price() as u64)
        .wrapping_add(d.ask_qty() as u64)
        .wrapping_add(d.price_exponent() as u64)
        .wrapping_add(d.qty_exponent() as u64);
    mix(acc, d.symbol().unwrap())
}

/// Checked decode, then a read of every field.
#[inline(never)]
fn ticker_try_decode(buf: &[u8]) -> u64 {
    ticker_sum(&bt::BookTickerDecoder::try_decode(buf, 0).unwrap())
}

/// Unchecked decode, then a read of every field.
#[inline(never)]
fn ticker_decode_unchecked(buf: &[u8]) -> u64 {
    debug_assert!(buf.len() >= 8 + 42 + 2 + TICKER_SYMBOL.len());
    // SAFETY: `decode_arm` passes a complete BookTicker frame (checked against the reference).
    ticker_sum(&unsafe { bt::BookTickerDecoder::decode_unchecked(buf, 0) })
}

/// The floor for the `ticker/decode` arms.
#[inline(never)]
fn ticker_decode_handwritten(buf: &[u8]) -> u64 {
    let (b, symbol) = buf.split_first_chunk::<52>().unwrap();
    assert_eq!(b[0..8], [42, 0, 1, 0, 210, 2, 0, 0]);
    let word = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let acc = word(8)
        .wrapping_add(word(16))
        .wrapping_add(word(24))
        .wrapping_add(word(32))
        .wrapping_add(word(40))
        .wrapping_add(b[48] as i8 as u64)
        .wrapping_add(b[49] as i8 as u64);
    mix(
        acc,
        &symbol[..usize::from(u16::from_le_bytes([b[50], b[51]]))],
    )
}

// OrderUpdate: required fields, ten optional ones at the end of the block (two
// from version 1) and two strings, the shape of an exchange's order updates.

/// Block offsets and sizes of the optional fields, in wire order.
const UPDATE_OPTIONAL: [(usize, usize); 10] = [
    (42, 8),
    (50, 8),
    (58, 8),
    (66, 8),
    (74, 8),
    (82, 8),
    (90, 4),
    (94, 8),
    (102, 8),
    (110, 4),
];

/// The frame written with plain slice writes, every other optional field null, and its sum.
fn update_reference() -> (Vec<u8>, u64) {
    let mut block = vec![0u8; 114];
    let mut sum = 0u64;
    for (i, v) in [9_000_001i64, 4_242, 6_500_012, 6_500_010, 3]
        .into_iter()
        .enumerate()
    {
        block[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        sum = sum.wrapping_add(v as u64);
    }
    block[40] = ou::Side::Sell as u8;
    block[41] = ou::OrderStatus::PartiallyFilled as u8;
    sum += 2;
    for (i, (at, size)) in UPDATE_OPTIONAL.into_iter().enumerate() {
        let v = if i % 2 == 0 {
            700 + i as i64
        } else {
            i64::MIN >> (64 - 8 * size)
        };
        block[at..at + size].copy_from_slice(&v.to_le_bytes()[..size]);
        sum += if i % 2 == 0 { v as u64 } else { 0 };
    }
    let mut b = Vec::new();
    for h in [114u16, 1, 723, 1] {
        b.extend_from_slice(&h.to_le_bytes());
    }
    b.extend_from_slice(&block);
    for text in [TICKER_SYMBOL, b"x-ab12cd34ef56"] {
        b.push(text.len() as u8);
        b.extend_from_slice(text);
        sum = mix(sum, text);
    }
    (b, sum)
}

/// Checked decode, then every field through its getter.
#[inline(never)]
fn update_getters(buf: &[u8]) -> u64 {
    let d = ou::OrderUpdateDecoder::try_decode(buf, 0).unwrap();
    let mut acc = [
        d.update_id(),
        d.order_id(),
        d.price(),
        d.last_price(),
        d.last_qty(),
        d.trade_id().unwrap_or(0),
        d.stop_price().unwrap_or(0),
        d.trailing_delta().unwrap_or(0),
        d.trailing_time().unwrap_or(0),
        d.iceberg_qty().unwrap_or(0),
        d.strategy_id().unwrap_or(0),
        i64::from(d.strategy_type().unwrap_or(0)),
        d.counter_order_id().unwrap_or(0),
        d.pegged_price().unwrap_or(0),
        i64::from(d.peg_offset().unwrap_or(0)),
    ]
    .into_iter()
    .fold(0u64, |a, v| a.wrapping_add(v as u64));
    acc = acc
        .wrapping_add(d.side() as u64)
        .wrapping_add(d.status() as u64);
    mix(mix(acc, d.symbol().unwrap()), d.client_order_id().unwrap())
}

/// The floor for `update/decode/getters`: one test for the block, enums as raw bytes.
#[inline(never)]
fn update_handwritten(buf: &[u8]) -> u64 {
    let (b, mut tail) = buf.split_first_chunk::<122>().unwrap();
    assert_eq!(b[0..8], [114, 0, 1, 0, 211, 2, 1, 0]);
    let word = |at: usize| i64::from_le_bytes(b[8 + at..16 + at].try_into().unwrap());
    let half = |at: usize| i32::from_le_bytes(b[8 + at..12 + at].try_into().unwrap());
    let long = |at| Some(word(at)).filter(|v| *v != i64::MIN).unwrap_or(0) as u64;
    let int = |at| Some(half(at)).filter(|v| *v != i32::MIN).unwrap_or(0) as u64;
    let mut acc = (0..5).fold(0u64, |a, i| a.wrapping_add(word(i * 8) as u64));
    for (at, size) in UPDATE_OPTIONAL {
        acc = acc.wrapping_add(if size == 8 { long(at) } else { int(at) });
    }
    acc = acc
        .wrapping_add(u64::from(b[48]))
        .wrapping_add(u64::from(b[49]));
    for _ in 0..2 {
        let (len, rest) = tail.split_first().unwrap();
        let (text, rest) = rest.split_at(usize::from(*len));
        acc = mix(acc, text);
        tail = rest;
    }
    acc
}

/// What a duplicate costs: the id of a frame, compared with the last one seen.
#[inline(never)]
fn update_seen(buf: &[u8]) -> u64 {
    let id = ou::OrderUpdateDecoder::try_decode(buf, 0)
        .unwrap()
        .update_id();
    u64::from(id <= black_box(9_000_001))
}

/// Shared-handler arm: each of the four handler results must equal `expected` before timing.
fn shared_arm<R: Runner>(
    r: &mut R,
    name: &str,
    frame: &[u8],
    expected: FourResults,
    decode: fn(&[u8]) -> FourResults,
) {
    assert_eq!(decode(frame), expected, "{name}: handler results");
    r.arm(name, || {
        let o = decode(black_box(frame));
        o[0].wrapping_add(o[1])
            .wrapping_add(o[2])
            .wrapping_add(o[3])
    });
}

fn shared_arms<R: Runner>(r: &mut R) {
    let l2s = l2_src();
    let l2_ref = l2_reference(&l2s);
    let l2_exp = l2_shared_expected(&l2s);
    for (name, decode) in [
        (
            "l2/shared/random_access",
            l2_shared_random as fn(&[u8]) -> FourResults,
        ),
        ("l2/shared/memoized", l2_shared_memoized),
        ("l2/shared/into_chain", l2_shared_into),
        ("l2/shared/ordered", l2_shared_ordered),
    ] {
        shared_arm(r, name, &l2_ref, l2_exp, decode);
    }

    let ts = trades_src();
    let tr_ref = trades_reference(&ts);
    let tr_exp = trades_shared_expected(&ts);
    for (name, decode) in [
        (
            "trades/shared/random_access",
            trades_shared_random as fn(&[u8]) -> FourResults,
        ),
        ("trades/shared/memoized", trades_shared_memoized),
        ("trades/shared/into_chain", trades_shared_into),
        ("trades/shared/ordered", trades_shared_ordered),
    ] {
        shared_arm(r, name, &tr_ref, tr_exp, decode);
    }
}

fn arms<R: Runner>(r: &mut R) {
    shared_arms(r);
    let (ticker_ref, ticker_sum) = ticker_reference();
    for (name, decode) in [
        (
            "ticker/decode/try_decode",
            ticker_try_decode as fn(&[u8]) -> u64,
        ),
        ("ticker/decode/decode_unchecked", ticker_decode_unchecked),
        ("ticker/decode/handwritten", ticker_decode_handwritten),
    ] {
        decode_arm(r, name, &ticker_ref, ticker_sum, decode);
    }
    let ts = ticker_src();
    for (name, encode) in [
        (
            "ticker/encode/fixed",
            ticker_fixed as fn(&mut [u8], &TickerSrc) -> usize,
        ),
        ("ticker/encode/fixed_unchecked", ticker_fixed_unchecked),
        ("ticker/encode/holder", ticker_holder),
        ("ticker/encode/holder_unchecked", ticker_holder_unchecked),
        ("ticker/encode/handwritten", ticker_handwritten),
    ] {
        encode_arm(r, name, &ts, &ticker_ref, encode);
    }
    let l2s = l2_src();
    let l2_ref = l2_reference(&l2s);
    let l2_sum = l2_checksum(&l2s);
    // One call per arm, no loop: on x86-64 the loop calls each arm through a pointer, which adds
    // one or two instructions to every count.
    encode_arm(r, "l2/encode/add", &l2s, &l2_ref, l2_add);
    encode_arm(r, "l2/encode/add_struct", &l2s, &l2_ref, l2_add_struct);
    encode_arm(r, "l2/encode/bulk_add", &l2s, &l2_ref, l2_bulk_add);
    encode_arm(
        r,
        "l2/encode/add_unchecked",
        &l2s,
        &l2_ref,
        l2_add_unchecked,
    );
    encode_arm(
        r,
        "l2/encode/add_struct_unchecked",
        &l2s,
        &l2_ref,
        l2_add_struct_unchecked,
    );
    encode_arm(
        r,
        "l2/encode/bulk_add_unchecked",
        &l2s,
        &l2_ref,
        l2_bulk_add_unchecked,
    );
    encode_arm(r, "l2/encode/levels_from", &l2s, &l2_ref, l2_levels_from);
    encode_arm(r, "l2/encode/holder", &l2s, &l2_ref, l2_holder);
    encode_arm(
        r,
        "l2/encode/holder_unchecked",
        &l2s,
        &l2_ref,
        l2_holder_unchecked,
    );
    encode_arm(r, "l2/encode/handwritten", &l2s, &l2_ref, l2_handwritten);
    encode_arm(
        r,
        "l2/encode/handwritten_entries",
        &l2s,
        &l2_ref,
        l2_handwritten_entries,
    );
    for (name, decode) in [
        (
            "l2/decode/into_chain",
            l2_decode_into_chain as fn(&[u8]) -> u64,
        ),
        ("l2/decode/random_access", l2_decode_random),
        ("l2/decode/memoized", l2_decode_memoized),
        ("l2/decode/unchecked", l2_decode_unchecked),
        ("l2/decode/handwritten", l2_decode_handwritten),
    ] {
        decode_arm(r, name, &l2_ref, l2_sum, decode);
    }

    let obs = ob_src();
    let ob_ref = ob_reference(&obs);
    for (name, encode) in [
        ("ob/encode/add", ob_add as fn(&mut [u8], &ObSrc) -> usize),
        ("ob/encode/add_unchecked", ob_add_unchecked),
        ("ob/encode/add_counted", ob_add_counted),
        ("ob/encode/add_counted_unchecked", ob_add_counted_unchecked),
        ("ob/encode/add_struct", ob_add_struct),
        ("ob/encode/add_struct_unchecked", ob_add_struct_unchecked),
        ("ob/encode/bulk_add", ob_bulk_add),
        ("ob/encode/bulk_add_unchecked", ob_bulk_add_unchecked),
        ("ob/encode/add_checked", ob_add_checked),
        ("ob/encode/add_checked_unchecked", ob_add_checked_unchecked),
        ("ob/encode/start_entry", ob_start_entry),
        ("ob/encode/start_entry_unchecked", ob_start_entry_unchecked),
        ("ob/encode/unknown_size", ob_unknown_size),
        (
            "ob/encode/unknown_size_unchecked",
            ob_unknown_size_unchecked,
        ),
        ("ob/encode/levels_from", ob_levels_from),
        ("ob/encode/levels_from_unchecked", ob_levels_from_unchecked),
        ("ob/encode/holder", ob_holder),
        ("ob/encode/holder_unchecked", ob_holder_unchecked),
        ("ob/encode/handwritten", ob_handwritten),
        ("ob/encode/sbe_tool", ob_sbe_tool),
    ] {
        encode_arm(r, name, &obs, &ob_ref, encode);
    }
    let ob_sum = ob_checksum(&obs);
    for (name, decode) in [
        (
            "ob/decode/random_access",
            ob_decode_random as fn(&[u8]) -> u64,
        ),
        ("ob/decode/into_chain", ob_decode_into_chain),
        ("ob/decode/unchecked", ob_decode_unchecked),
        ("ob/decode/handwritten", ob_decode_handwritten),
        ("ob/decode/sbe_tool", ob_decode_sbe_tool),
    ] {
        decode_arm(r, name, &ob_ref, ob_sum, decode);
    }
    bulk_arm(
        r,
        "ob/decode/bulk_decode_into",
        &ob_ref,
        &obs.entries,
        ob_bulk_decode,
    );
    bulk_arm(
        r,
        "ob/decode/bulk_handwritten",
        &ob_ref,
        &obs.entries,
        ob_bulk_handwritten,
    );
    bulk_arm(r, "ob/decode/collect", &ob_ref, &obs.entries, ob_collect);
    bulk_arm(
        r,
        "l2/decode/bulk_decode_into",
        &l2_ref,
        &l2s.entries,
        l2_bulk_decode,
    );

    let ts = trades_src();
    let tr_ref = trades_reference(&ts);
    assert_eq!(tr_ref.len(), TRADES_FRAME);
    let tr_sum = trades_checksum(&ts);
    let text = text_trades_src(&ts);
    encode_arm(r, "trades/encode/add_text", &text, &tr_ref, trades_add_text);
    random_text_arm(r, "trades/encode/add_text_5_to_12", 5..=12);
    random_text_arm(r, "trades/encode/add_text_1_to_40", 1..=40);
    fixed_text_arms(r);
    encode_arm(r, "trades/encode/add", &ts, &tr_ref, trades_add);
    encode_arm(
        r,
        "trades/encode/add_unchecked",
        &ts,
        &tr_ref,
        trades_add_unchecked,
    );
    encode_arm(
        r,
        "trades/encode/fills_from",
        &ts,
        &tr_ref,
        trades_fills_from,
    );
    encode_arm(
        r,
        "trades/encode/handwritten",
        &ts,
        &tr_ref,
        trades_handwritten,
    );
    for (name, decode) in [
        (
            "trades/decode/into_chain",
            trades_decode_into_chain as fn(&[u8]) -> u64,
        ),
        ("trades/decode/accessors", trades_decode_accessors),
        ("trades/decode/memoized", trades_decode_memoized),
        ("trades/decode/unchecked", trades_decode_unchecked),
        ("trades/decode/handwritten", trades_decode_handwritten),
    ] {
        decode_arm(r, name, &tr_ref, tr_sum, decode);
    }
    car_arms(r);
    let (frame, sum) = update_reference();
    for (name, expected, decode) in [
        (
            "update/decode/getters",
            sum,
            update_getters as fn(&[u8]) -> u64,
        ),
        ("update/decode/handwritten", sum, update_handwritten),
        ("update/seen/try_decode", 1, update_seen),
    ] {
        decode_arm(r, name, &frame, expected, decode);
    }
    let trades = trades_src();
    encode_arm(
        r,
        "trades/encode/add_struct_text",
        &text_trades_src(&trades),
        &trades_reference(&trades),
        trades_add_struct_text,
    );
}

struct CarSrc {
    fixed: car::CarFixedFields,
    fuel: Vec<(u16, f32, Vec<u8>)>,
    perf: Vec<(u8, Vec<car::PerformanceFiguresAccelerationEntry>)>,
    text: [Vec<u8>; 3],
}

/// The values of `BASELINE`, the frame Java's sbe-tool encoder wrote.
fn car_src() -> CarSrc {
    let accel = |rows: [(u16, f32); 3]| {
        rows.map(|(mph, seconds)| car::PerformanceFiguresAccelerationEntry { mph, seconds })
            .to_vec()
    };
    let mut extras = car::OptionalExtras::default();
    extras.sports_pack(true).cruise_control(true);
    CarSrc {
        fixed: car::CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: car::BooleanType::T,
            code: car::Model::A,
            some_numbers: [1, 2, 3, 4],
            vehicle_code: *b"abcdef",
            extras,
            engine: car::Engine::new(
                2000,
                4,
                *b"123",
                35,
                car::BooleanType::T,
                car::Booster::new(car::BoostType::NITROUS, 200),
            ),
        },
        fuel: vec![
            (30, 35.9, b"Urban Cycle".to_vec()),
            (55, 49.0, b"Combined Cycle".to_vec()),
            (75, 40.0, b"Highway Cycle".to_vec()),
        ],
        perf: vec![
            (95, accel([(30, 4.0), (60, 7.5), (100, 12.2)])),
            (99, accel([(30, 3.8), (60, 7.1), (100, 11.8)])),
        ],
        text: [b"Honda".to_vec(), b"Civic VTi".to_vec(), b"abcdef".to_vec()],
    }
}

#[inline(never)]
fn car_add(buf: &mut [u8], s: &CarSrc) -> usize {
    car::CarEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&s.fixed)
        .fuel_figures(s.fuel.len() as u16, |g| {
            for (speed, mpg, usage) in &s.fuel {
                g.add(|mut e| {
                    e.speed(*speed).mpg(*mpg);
                    e.usage_description(usage)
                })?;
            }
            Ok(())
        })
        .unwrap()
        .performance_figures(s.perf.len() as u16, |g| {
            for (octane, rows) in &s.perf {
                g.add(|mut e| {
                    e.octane_rating(*octane);
                    e.acceleration(rows.len() as u16, |a| {
                        for row in rows {
                            a.add_struct(row)?;
                        }
                        Ok(())
                    })
                })?;
            }
            Ok(())
        })
        .unwrap()
        .manufacturer(&s.text[0])
        .unwrap()
        .model(&s.text[1])
        .unwrap()
        .activation_code(&s.text[2])
        .unwrap()
        .encoded_length_with_header()
}

#[inline(never)]
fn car_from(buf: &mut [u8], s: &CarSrc) -> usize {
    car::CarEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&s.fixed)
        .fuel_figures_from(&s.fuel, |mut e, (speed, mpg, usage)| {
            e.speed(*speed).mpg(*mpg);
            e.usage_description(usage)
        })
        .unwrap()
        .performance_figures_from(&s.perf, |mut e, (octane, rows)| {
            e.octane_rating(*octane);
            e.acceleration_from(rows.iter().cloned())
        })
        .unwrap()
        .manufacturer(&s.text[0])
        .unwrap()
        .model(&s.text[1])
        .unwrap()
        .activation_code(&s.text[2])
        .unwrap()
        .encoded_length_with_header()
}

/// The floor for the `car/encode` arms: a cursor that tests the length of each piece once.
#[inline(never)]
fn car_handwritten(buf: &mut [u8], s: &CarSrc) -> usize {
    #[inline(always)]
    fn block<'a, const N: usize>(at: &mut &'a mut [u8]) -> &'a mut [u8; N] {
        let (head, rest) = std::mem::take(at).split_first_chunk_mut::<N>().unwrap();
        *at = rest;
        head
    }
    #[inline(always)]
    fn text(at: &mut &mut [u8], v: &[u8]) {
        *block::<4>(at) = (v.len() as u32).to_le_bytes();
        let (dst, rest) = std::mem::take(at).split_at_mut(v.len());
        dst.copy_from_slice(v);
        *at = rest;
    }
    #[inline(always)]
    fn dimension(at: &mut &mut [u8], block_length: u16, count: usize) {
        let d = block::<4>(at);
        d[0..2].copy_from_slice(&block_length.to_le_bytes());
        d[2..4].copy_from_slice(&(count as u16).to_le_bytes());
    }
    let total = buf.len();
    let mut rest = buf;
    let b = block::<53>(&mut rest);
    b[0..8].copy_from_slice(&[45, 0, 1, 0, 1, 0, 0, 0]);
    b[8..16].copy_from_slice(&s.fixed.serial_number.to_le_bytes());
    b[16..18].copy_from_slice(&s.fixed.model_year.to_le_bytes());
    b[18] = s.fixed.available as u8;
    b[19] = s.fixed.code as u8;
    for (slot, n) in b[20..36]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&s.fixed.some_numbers)
    {
        *slot = n.to_le_bytes();
    }
    b[36..42].copy_from_slice(&s.fixed.vehicle_code);
    b[42] = s.fixed.extras.raw();
    b[43..53].copy_from_slice(&s.fixed.engine.0);
    dimension(&mut rest, 6, s.fuel.len());
    for (speed, mpg, usage) in &s.fuel {
        let e = block::<6>(&mut rest);
        e[0..2].copy_from_slice(&speed.to_le_bytes());
        e[2..6].copy_from_slice(&mpg.to_le_bytes());
        text(&mut rest, usage);
    }
    dimension(&mut rest, 1, s.perf.len());
    for (octane, rows) in &s.perf {
        block::<1>(&mut rest)[0] = *octane;
        dimension(&mut rest, 6, rows.len());
        for row in rows {
            let e = block::<6>(&mut rest);
            e[0..2].copy_from_slice(&row.mph.to_le_bytes());
            e[2..6].copy_from_slice(&row.seconds.to_le_bytes());
        }
    }
    for v in &s.text {
        text(&mut rest, v);
    }
    total - rest.len()
}

fn car_checksum(s: &CarSrc) -> u64 {
    let mut acc = s.fixed.serial_number + u64::from(s.fixed.model_year);
    for (speed, mpg, usage) in &s.fuel {
        acc = mix(car_row(acc, *speed, *mpg), usage);
    }
    for (octane, rows) in &s.perf {
        acc = acc.wrapping_add(u64::from(*octane));
        for row in rows {
            acc = car_row(acc, row.mph, row.seconds);
        }
    }
    s.text.iter().fold(acc, |acc, v| mix(acc, v))
}

#[inline(always)]
fn car_row(acc: u64, a: u16, b: f32) -> u64 {
    acc.wrapping_add(u64::from(a))
        .wrapping_add(u64::from(b.to_bits()))
}

#[inline(never)]
fn car_decode_random(buf: &[u8]) -> u64 {
    let d = car::CarDecoder::try_decode(buf, 0).unwrap();
    let mut acc = d.serial_number() + u64::from(d.model_year());
    for e in d.fuel_figures().unwrap() {
        let e = e.unwrap();
        acc = mix(
            car_row(acc, e.speed(), e.mpg()),
            e.usage_description().unwrap(),
        );
    }
    for e in d.performance_figures().unwrap() {
        let e = e.unwrap();
        acc = acc.wrapping_add(u64::from(e.octane_rating()));
        for row in e.acceleration().unwrap() {
            acc = car_row(acc, row.mph(), row.seconds());
        }
    }
    acc = mix(acc, d.manufacturer().unwrap());
    acc = mix(acc, d.model().unwrap());
    mix(acc, d.activation_code().unwrap())
}

#[inline(never)]
fn car_decode_into_chain(buf: &[u8]) -> u64 {
    let d = car::CarDecoder::try_decode(buf, 0).unwrap();
    let mut acc = d.serial_number() + u64::from(d.model_year());
    let (manufacturer, d) = d
        .into_fuel_figures(|e| -> Result<_, car::sbe_rt::DecodeError> {
            let row = car_row(acc, e.speed(), e.mpg());
            let (usage, done) = e.into_usage_description()?;
            acc = mix(row, usage);
            Ok(done)
        })
        .unwrap()
        .into_performance_figures(|e| -> Result<_, car::sbe_rt::DecodeError> {
            acc = acc.wrapping_add(u64::from(e.octane_rating()));
            let mut rows = e.into_acceleration()?;
            for row in &mut rows {
                acc = car_row(acc, row.mph(), row.seconds());
            }
            rows.finish()
        })
        .unwrap()
        .into_manufacturer()
        .unwrap();
    let (model, d) = d.into_model().unwrap();
    let (code, _) = d.into_activation_code().unwrap();
    mix(mix(mix(acc, manufacturer), model), code)
}

/// The floor for the `car/decode` arms: each piece's length is tested once.
#[inline(never)]
fn car_decode_handwritten(buf: &[u8]) -> u64 {
    #[inline(always)]
    fn block<'a, const N: usize>(at: &mut &'a [u8]) -> &'a [u8; N] {
        let (head, rest) = at.split_first_chunk::<N>().unwrap();
        *at = rest;
        head
    }
    #[inline(always)]
    fn text<'a>(at: &mut &'a [u8]) -> &'a [u8] {
        let len = u32::from_le_bytes(*block::<4>(at)) as usize;
        let (v, rest) = at.split_at(len);
        *at = rest;
        v
    }
    #[inline(always)]
    fn count(at: &mut &[u8]) -> u16 {
        let d = block::<4>(at);
        u16::from_le_bytes([d[2], d[3]])
    }
    #[inline(always)]
    fn row(acc: u64, e: &[u8; 6]) -> u64 {
        car_row(
            acc,
            u16::from_le_bytes([e[0], e[1]]),
            f32::from_le_bytes([e[2], e[3], e[4], e[5]]),
        )
    }
    let mut rest = buf;
    let b = block::<53>(&mut rest);
    assert_eq!(b[0..8], [45, 0, 1, 0, 1, 0, 0, 0]);
    let mut acc = u64::from_le_bytes(b[8..16].try_into().unwrap())
        + u64::from(u16::from_le_bytes([b[16], b[17]]));
    for _ in 0..count(&mut rest) {
        acc = row(acc, block(&mut rest));
        acc = mix(acc, text(&mut rest));
    }
    for _ in 0..count(&mut rest) {
        acc = acc.wrapping_add(u64::from(block::<1>(&mut rest)[0]));
        for _ in 0..count(&mut rest) {
            acc = row(acc, block(&mut rest));
        }
    }
    for _ in 0..3 {
        acc = mix(acc, text(&mut rest));
    }
    acc
}

fn car_arms<R: Runner>(r: &mut R) {
    let s = car_src();
    for (name, encode) in [
        ("car/encode/add", car_add as fn(&mut [u8], &CarSrc) -> usize),
        ("car/encode/from", car_from),
        ("car/encode/handwritten", car_handwritten),
    ] {
        encode_arm(r, name, &s, common::BASELINE, encode);
    }
    let sum = car_checksum(&s);
    for (name, decode) in [
        (
            "car/decode/random_access",
            car_decode_random as fn(&[u8]) -> u64,
        ),
        ("car/decode/into_chain", car_decode_into_chain),
        ("car/decode/handwritten", car_decode_handwritten),
    ] {
        decode_arm(r, name, common::BASELINE, sum, decode);
    }
}

struct Crit<'a>(criterion::BenchmarkGroup<'a, criterion::measurement::WallTime>);

impl Runner for Crit<'_> {
    fn arm<F: FnMut() -> u64>(&mut self, name: &str, mut op: F) {
        self.0.bench_function(name, |b| b.iter(&mut op));
    }
}

/// Holds the counter read that follows until every earlier instruction has completed.
#[inline(always)]
fn ordering_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `lfence` is SSE2, part of every x86-64 CPU; it touches no memory.
    unsafe {
        core::arch::x86_64::_mm_lfence()
    };
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `isb` only flushes the pipeline; it touches no memory or stack.
    unsafe {
        core::arch::asm!("isb", options(nostack, preserves_flags))
    };
}

struct Percentiles {
    clock: quanta::Clock,
    /// Operations per sample.
    batch: u64,
    samples: usize,
    rows: Vec<(String, Histogram<u64>)>,
}

impl Runner for Percentiles {
    fn arm<F: FnMut() -> u64>(&mut self, name: &str, mut op: F) {
        if !selected(name) {
            return;
        }
        for _ in 0..200_000 {
            black_box(op());
        }
        // Picoseconds per operation, so a 20 ns operation keeps three digits.
        let mut h = Histogram::<u64>::new_with_bounds(1, 1_000_000_000_000, 3).unwrap();
        // ANCHOR: percentile_loop
        for _ in 0..self.samples {
            ordering_fence();
            let start = self.clock.raw();
            ordering_fence();
            for _ in 0..self.batch {
                black_box(op());
            }
            ordering_fence();
            let ns = self.clock.delta_as_nanos(start, self.clock.raw());
            h.saturating_record(ns * 1_000 / self.batch);
        }
        // ANCHOR_END: percentile_loop
        self.rows.push((name.to_string(), h));
    }
}

fn percentile_table() {
    let quick = std::env::var_os("FAST_GROUPS_QUICK").is_some();
    let batch = std::env::var("FAST_GROUPS_BATCH").map_or(1_000, |n| n.parse::<u64>().unwrap());
    let samples = if batch == 1 { 1_000_000 } else { 50_000 };
    let mut p = Percentiles {
        clock: quanta::Clock::new(),
        batch,
        samples: if quick { samples / 25 } else { samples },
        rows: Vec::new(),
    };
    // What every sample carries: two counter reads and an empty operation.
    p.arm("clock", || 0);
    arms(&mut p);
    if std::env::var_os("FAST_GROUPS_HISTOGRAM").is_some() {
        for (name, h) in &p.rows {
            for v in h.iter_recorded() {
                println!("{name}\t{}\t{}", v.value_iterated_to(), v.count_at_value());
            }
        }
        return;
    }
    println!("| arm | n ops | samples x batch | min ns | p50 ns | p99 ns | p99.99 ns | max ns |");
    println!("|---|---|---|---|---|---|---|---|");
    let ns = |ps: u64| ps as f64 / 1_000.0;
    for (name, h) in &p.rows {
        println!(
            "| {name} | {} | {} x {batch} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} |",
            h.len() * batch,
            h.len(),
            ns(h.min()),
            ns(h.value_at_quantile(0.5)),
            ns(h.value_at_quantile(0.99)),
            ns(h.value_at_quantile(0.9999)),
            ns(h.max()),
        );
    }
}

/// `FAST_GROUPS_ARM=<name>` keeps one arm; unset keeps them all.
fn selected(name: &str) -> bool {
    std::env::var("FAST_GROUPS_ARM").map_or(true, |arm| arm == name)
}

/// Runs each selected arm a fixed number of times, with no clock: for Callgrind.
struct Count(u64);

impl Runner for Count {
    fn arm<F: FnMut() -> u64>(&mut self, name: &str, mut op: F) {
        if selected(name) {
            for _ in 0..self.0 {
                black_box(op());
            }
            println!("ran {name}");
        }
    }
}

fn main() {
    if let Ok(n) = std::env::var("FAST_GROUPS_COUNT") {
        arms(&mut Count(n.parse().unwrap()));
        return;
    }
    if std::env::var_os("FAST_GROUPS_PERCENTILES").is_some() {
        percentile_table();
        return;
    }
    let mut c = Criterion::default().configure_from_args();
    {
        let mut g = c.benchmark_group("fast_groups");
        g.sample_size(50);
        g.warm_up_time(std::time::Duration::from_secs(1));
        g.measurement_time(std::time::Duration::from_secs(3));
        let mut r = Crit(g);
        arms(&mut r);
        r.0.finish();
    }
    c.final_summary();
}
