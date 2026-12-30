use crate::fields::*;
use crate::{Runner, fut_ergo as fe, ord_ergo as oe, spot_ergo as se};
use std::hint::black_box;
use zerocopy::{
    FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout, Unaligned, little_endian as zle,
};

#[inline(always)]
pub fn mix(acc: u64, v: &[u8]) -> u64 {
    acc.wrapping_add(v.len() as u64)
        .wrapping_add(v.first().map_or(0, |b| u64::from(*b)))
}
#[inline(always)]
pub fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

//execution report: 54 fields, 6 strings
#[inline(always)]
fn exec_hand_open(buf: &[u8]) -> Option<(&[u8; 282], &[u8])> {
    let (h, rest) = buf.split_first_chunk::<8>()?;
    if u16_at(h, 2) != 603 || u16_at(h, 4) != 3 || usize::from(u16_at(h, 0)) != 282 {
        return None;
    }
    rest.split_first_chunk::<282>()
}
#[inline(always)]
fn text8<'a>(at: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, rest) = at.split_first()?;
    let (v, rest) = rest.split_at_checked(usize::from(*len))?;
    *at = rest;
    Some(v)
}
#[inline(never)]
fn exec_all_hand(buf: &[u8]) -> u64 {
    let (b, mut tail) = exec_hand_open(buf).unwrap();
    let mut acc = exec_hand(b);
    for _ in 0..6 {
        acc = mix(acc, text8(&mut tail).unwrap());
    }
    acc
}
#[inline(never)]
fn exec_all_zc(buf: &[u8]) -> u64 {
    let (b, mut tail) = exec_hand_open(buf).unwrap();
    let mut acc = exec_zc(zerocopy::transmute_ref!(b));
    for _ in 0..6 {
        acc = mix(acc, text8(&mut tail).unwrap());
    }
    acc
}
#[inline(never)]
fn exec_all_getters(buf: &[u8]) -> u64 {
    let d = se::ExecutionReportEventDecoder::try_decode(buf, 0).unwrap();
    let mut acc = exec_ergo(&d);
    acc = mix(acc, d.symbol().unwrap());
    acc = mix(acc, d.client_order_id().unwrap());
    acc = mix(acc, d.orig_client_order_id().unwrap());
    acc = mix(acc, d.commission_asset().unwrap());
    acc = mix(acc, d.reject_reason().unwrap());
    mix(acc, d.counter_symbol().unwrap())
}
#[inline(never)]
fn exec_all_into(buf: &[u8]) -> u64 {
    let d = se::ExecutionReportEventDecoder::try_decode(buf, 0).unwrap();
    let mut acc = exec_ergo(&d);
    let (v, d) = d.into_symbol().unwrap();
    acc = mix(acc, v);
    let (v, d) = d.into_client_order_id().unwrap();
    acc = mix(acc, v);
    let (v, d) = d.into_orig_client_order_id().unwrap();
    acc = mix(acc, v);
    let (v, d) = d.into_commission_asset().unwrap();
    acc = mix(acc, v);
    let (v, d) = d.into_reject_reason().unwrap();
    acc = mix(acc, v);
    let (v, _) = d.into_counter_symbol().unwrap();
    mix(acc, v)
}
#[inline(never)]
fn exec_all_tool(buf: &[u8]) -> u64 {
    use spot::execution_report_event_codec::decoder::ExecutionReportEventDecoder as D;
    let h = spot::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(spot::ReadBuf::new(buf), 0);
    assert!(h.template_id() == 603 && h.schema_id() == 3);
    let mut d = D::default().header(h, 0);
    let mut acc = exec_tool(&d);
    let c = d.symbol_decoder();
    acc = mix(acc, d.symbol_slice(c));
    let c = d.client_order_id_decoder();
    acc = mix(acc, d.client_order_id_slice(c));
    let c = d.orig_client_order_id_decoder();
    acc = mix(acc, d.orig_client_order_id_slice(c));
    let c = d.commission_asset_decoder();
    acc = mix(acc, d.commission_asset_slice(c));
    let c = d.reject_reason_decoder();
    acc = mix(acc, d.reject_reason_slice(c));
    let c = d.counter_symbol_decoder();
    mix(acc, d.counter_symbol_slice(c))
}

// what an order manager reads: ids, states (matched), last fill, client id
macro_rules! order_state {
    ($st:expr, $ty:expr, $side:expr, $id:expr, $lp:expr, $lq:expr, $eq:expr, $cid:expr, $S:ident, $E:ident, $D:ident) => {{
        let mut acc = mix($id as u64, $cid);
        acc = acc.wrapping_add(match $st {
            $S::New | $S::PendingNew => 1,
            $S::PartiallyFilled => 2,
            $S::Filled => 3,
            $S::Canceled | $S::Expired | $S::Rejected => 4,
            _ => 9,
        });
        if $ty == $E::Trade {
            let q = $lq as u64;
            acc = if $side == $D::Buy {
                acc.wrapping_add(q)
            } else {
                acc.wrapping_sub(q)
            };
            acc = acc.wrapping_add($lp as u64);
        }
        acc.wrapping_add($eq as u64)
    }};
}
#[inline(never)]
fn exec_state_ergo(buf: &[u8]) -> u64 {
    use se::{ExecutionType as E, OrderSide as D, OrderStatus as S};
    let d = se::ExecutionReportEventDecoder::try_decode(buf, 0).unwrap();
    order_state!(
        d.order_status(),
        d.execution_type(),
        d.side(),
        d.order_id(),
        d.last_price(),
        d.last_qty(),
        d.executed_qty(),
        d.client_order_id().unwrap(),
        S,
        E,
        D
    )
}
#[inline(never)]
fn exec_state_tool(buf: &[u8]) -> u64 {
    use spot::{
        execution_type::ExecutionType as E, order_side::OrderSide as D,
        order_status::OrderStatus as S,
    };
    let h = spot::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(spot::ReadBuf::new(buf), 0);
    assert!(h.template_id() == 603 && h.schema_id() == 3);
    let mut d = spot::execution_report_event_codec::decoder::ExecutionReportEventDecoder::default()
        .header(h, 0);
    let _ = d.symbol_decoder();
    let c = d.client_order_id_decoder();
    order_state!(
        d.order_status(),
        d.execution_type(),
        d.side(),
        d.order_id(),
        d.last_price(),
        d.last_qty(),
        d.executed_qty(),
        d.client_order_id_slice(c),
        S,
        E,
        D
    )
}
#[inline(never)]
fn exec_state_hand(buf: &[u8]) -> u64 {
    let (b, mut tail) = exec_hand_open(buf).unwrap();
    let w = |at: usize| i64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let _ = text8(&mut tail).unwrap();
    let mut acc = mix(w(35) as u64, text8(&mut tail).unwrap());
    acc = acc.wrapping_add(match b[95] {
        0 | 11 => 1,
        1 => 2,
        2 => 3,
        3 | 6 | 5 => 4,
        _ => 9,
    });
    if b[94] == 4 {
        acc = if b[92] == 0 {
            acc.wrapping_add(w(128) as u64)
        } else {
            acc.wrapping_sub(w(128) as u64)
        };
        acc = acc.wrapping_add(w(136) as u64);
    }
    acc.wrapping_add(w(112) as u64)
}

//depth: two groups of 16-byte levels
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned, Clone, Copy)]
#[repr(C)]
struct LevelZ {
    price: zle::I64,
    qty: zle::I64,
}
#[inline(always)]
fn depth_group<'a>(at: &mut &'a [u8]) -> Option<&'a [[u8; 16]]> {
    let (dim, rest) = at.split_first_chunk::<6>()?;
    if u16_at(dim, 0) != 16 {
        return None;
    }
    let (body, rest) =
        rest.split_at_checked(u32::from_le_bytes(dim[2..6].try_into().unwrap()) as usize * 16)?;
    *at = rest;
    Some(body.as_chunks::<16>().0)
}
#[inline(always)]
fn depth_open(buf: &[u8]) -> Option<(&[u8; 10], &[u8])> {
    let (h, rest) = buf.split_first_chunk::<8>()?;
    if u16_at(h, 2) != 200 || u16_at(h, 4) != 3 || u16_at(h, 0) != 10 {
        return None;
    }
    rest.split_first_chunk::<10>()
}
#[inline(always)]
fn depth_root(b: &[u8; 10]) -> u64 {
    (i64::from_le_bytes(b[0..8].try_into().unwrap()) as u64)
        .wrapping_add(b[8] as i8 as u64)
        .wrapping_add(b[9] as i8 as u64)
}
#[inline(never)]
fn depth_hand(buf: &[u8]) -> u64 {
    let (b, mut at) = depth_open(buf).unwrap();
    let mut acc = depth_root(b);
    for _ in 0..2 {
        for e in depth_group(&mut at).unwrap() {
            acc = acc
                .wrapping_add(u64::from_le_bytes(e[0..8].try_into().unwrap()))
                .wrapping_add(u64::from_le_bytes(e[8..16].try_into().unwrap()));
        }
    }
    acc
}
#[inline(never)]
fn depth_zc(buf: &[u8]) -> u64 {
    let (b, mut at) = depth_open(buf).unwrap();
    let mut acc = depth_root(b);
    for _ in 0..2 {
        let (dim, rest) = at.split_first_chunk::<6>().unwrap();
        assert!(u16_at(dim, 0) == 16);
        let n = u32::from_le_bytes(dim[2..6].try_into().unwrap()) as usize;
        let (levels, rest) = <[LevelZ]>::ref_from_prefix_with_elems(rest, n).unwrap();
        for l in levels {
            acc = acc
                .wrapping_add(l.price.get() as u64)
                .wrapping_add(l.qty.get() as u64);
        }
        at = rest;
    }
    acc
}
macro_rules! root {
    ($d:expr) => {
        ($d.last_update_id() as u64)
            .wrapping_add($d.price_exponent() as u64)
            .wrapping_add($d.qty_exponent() as u64)
    };
}
// ANCHOR: depth_getters
#[inline(never)]
fn depth_getters(buf: &[u8]) -> u64 {
    let d = se::DepthResponseDecoder::try_decode(buf, 0).unwrap();
    let mut acc = root!(d);
    for l in d.bids().unwrap() {
        acc = acc
            .wrapping_add(l.price() as u64)
            .wrapping_add(l.qty() as u64);
    }
    for l in d.asks().unwrap() {
        acc = acc
            .wrapping_add(l.price() as u64)
            .wrapping_add(l.qty() as u64);
    }
    acc
}
// ANCHOR_END: depth_getters
#[inline(never)]
fn depth_into(buf: &[u8]) -> u64 {
    let d = se::DepthResponseDecoder::try_decode(buf, 0).unwrap();
    let mut acc = root!(d);
    let mut it = d.into_bids().unwrap();
    for l in &mut it {
        acc = acc
            .wrapping_add(l.price() as u64)
            .wrapping_add(l.qty() as u64);
    }
    let mut it = it.finish().unwrap().into_asks().unwrap();
    for l in &mut it {
        acc = acc
            .wrapping_add(l.price() as u64)
            .wrapping_add(l.qty() as u64);
    }
    acc
}
#[inline(never)]
fn depth_unchecked(buf: &[u8]) -> u64 {
    let d = unsafe { se::DepthResponseDecoder::decode_unchecked(buf, 0) };
    let mut acc = root!(d);
    for l in d.bids().unwrap() {
        acc = acc
            .wrapping_add(l.price() as u64)
            .wrapping_add(l.qty() as u64);
    }
    for l in d.asks().unwrap() {
        acc = acc
            .wrapping_add(l.price() as u64)
            .wrapping_add(l.qty() as u64);
    }
    acc
}
#[inline(never)]
fn depth_tool(buf: &[u8]) -> u64 {
    let h = spot::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(spot::ReadBuf::new(buf), 0);
    assert!(h.template_id() == 200 && h.schema_id() == 3);
    let d = spot::depth_response_codec::decoder::DepthResponseDecoder::default().header(h, 0);
    let mut acc = root!(d);
    let mut g = d.bids_decoder();
    while g.advance().unwrap().is_some() {
        acc = acc
            .wrapping_add(g.price() as u64)
            .wrapping_add(g.qty() as u64);
    }
    let mut g = g.parent().unwrap().asks_decoder();
    while g.advance().unwrap().is_some() {
        acc = acc
            .wrapping_add(g.price() as u64)
            .wrapping_add(g.qty() as u64);
    }
    acc
}
// levels copied into a caller's book, the step after a snapshot
type Book = [(i64, i64); 64];
#[inline(never)]
fn depth_copy_ergo(buf: &[u8], out: &mut Book) -> u64 {
    let d = se::DepthResponseDecoder::try_decode(buf, 0).unwrap();
    for (o, l) in out.iter_mut().zip(d.bids().unwrap()) {
        *o = (l.price(), l.qty());
    }
    for (o, l) in out[32..].iter_mut().zip(d.asks().unwrap()) {
        *o = (l.price(), l.qty());
    }
    (out[19].1 + out[51].1) as u64
}
#[inline(never)]
fn depth_copy_hand(buf: &[u8], out: &mut Book) -> u64 {
    let (_, mut at) = depth_open(buf).unwrap();
    for s in [0, 32] {
        for (o, e) in out[s..].iter_mut().zip(depth_group(&mut at).unwrap()) {
            *o = (
                i64::from_le_bytes(e[0..8].try_into().unwrap()),
                i64::from_le_bytes(e[8..16].try_into().unwrap()),
            );
        }
    }
    (out[19].1 + out[51].1) as u64
}

//trades: one group, 42-byte entries, two flags
#[inline(never)]
fn trades_getters(buf: &[u8]) -> u64 {
    let d = se::TradesResponseDecoder::try_decode(buf, 0).unwrap();
    let mut acc = (d.price_exponent() as u64).wrapping_add(d.qty_exponent() as u64);
    for t in d.trades().unwrap() {
        for v in [
            t.id(),
            t.price(),
            t.qty(),
            t.quote_qty(),
            t.time(),
            t.is_buyer_maker() as i64,
            t.is_best_match() as i64,
        ] {
            acc = acc.wrapping_add(v as u64);
        }
    }
    acc
}
#[inline(never)]
fn trades_tool(buf: &[u8]) -> u64 {
    let h = spot::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(spot::ReadBuf::new(buf), 0);
    assert!(h.template_id() == 201 && h.schema_id() == 3);
    let d = spot::trades_response_codec::decoder::TradesResponseDecoder::default().header(h, 0);
    let mut acc = (d.price_exponent() as u64).wrapping_add(d.qty_exponent() as u64);
    let mut t = d.trades_decoder();
    while t.advance().unwrap().is_some() {
        for v in [
            t.id(),
            t.price(),
            t.qty(),
            t.quote_qty(),
            t.time(),
            t.is_buyer_maker() as i64,
            t.is_best_match() as i64,
        ] {
            acc = acc.wrapping_add(v as u64);
        }
    }
    acc
}
#[inline(never)]
fn trades_hand(buf: &[u8]) -> u64 {
    let (h, rest) = buf.split_first_chunk::<16>().unwrap();
    assert!(u16_at(h, 2) == 201 && u16_at(h, 4) == 3 && u16_at(h, 0) == 2 && u16_at(h, 10) == 42);
    let mut acc = (h[8] as i8 as u64).wrapping_add(h[9] as i8 as u64);
    let n = u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
    for e in rest[..n * 42].as_chunks::<42>().0 {
        for i in 0..5 {
            acc = acc.wrapping_add(u64::from_le_bytes(e[i * 8..i * 8 + 8].try_into().unwrap()));
        }
        acc = acc
            .wrapping_add(u64::from(e[40]))
            .wrapping_add(u64::from(e[41]));
    }
    acc
}

//futures book: FIX SBE incremental refresh, 4 + 4 entries
#[inline(always)]
fn md_ergo(e: &fe::NoMDEntriesEntryDecoder<'_>) -> u64 {
    e.mdentry_px()
        .mantissa()
        .map_or(0, |v| v as u64)
        .wrapping_add(e.mdentry_size().map_or(0, |v| v as u64))
        .wrapping_add(e.security_id() as u64)
        .wrapping_add(e.rpt_seq() as u64)
        .wrapping_add(e.number_of_orders().map_or(0, |v| v as u64))
        .wrapping_add(e.mdprice_level() as u64)
        .wrapping_add(e.mdupdate_action() as u64)
        .wrapping_add(e.mdentry_type() as u64)
        .wrapping_add(e.tradeable_size().map_or(0, |v| v as u64))
}
#[inline(always)]
fn oid_ergo(e: &fe::NoOrderIDEntriesEntryDecoder<'_>) -> u64 {
    e.order_id()
        .wrapping_add(e.mdorder_priority().unwrap_or(0))
        .wrapping_add(e.mddisplay_qty().map_or(0, |v| v as u64))
        .wrapping_add(e.reference_id().map_or(0, u64::from))
        .wrapping_add(e.order_update_action() as u64)
}
#[inline(never)]
fn fbook_getters(buf: &[u8]) -> u64 {
    let d = fe::MDIncrementalRefreshBook46Decoder::try_decode(buf, 0).unwrap();
    let mut acc = d
        .transact_time()
        .wrapping_add(d.match_event_indicator().raw() as u64);
    for e in d.no_mdentries().unwrap() {
        acc = acc.wrapping_add(md_ergo(&e));
    }
    for e in d.no_order_identries().unwrap() {
        acc = acc.wrapping_add(oid_ergo(&e));
    }
    acc
}
#[inline(never)]
fn fbook_into(buf: &[u8]) -> u64 {
    let d = fe::MDIncrementalRefreshBook46Decoder::try_decode(buf, 0).unwrap();
    let mut acc = d
        .transact_time()
        .wrapping_add(d.match_event_indicator().raw() as u64);
    let mut it = d.into_no_mdentries().unwrap();
    for e in &mut it {
        acc = acc.wrapping_add(md_ergo(&e));
    }
    let mut it = it.finish().unwrap().into_no_order_identries().unwrap();
    for e in &mut it {
        acc = acc.wrapping_add(oid_ergo(&e));
    }
    acc
}
#[inline(never)]
fn fbook_tool(buf: &[u8]) -> u64 {
    let h = fut::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(fut::ReadBuf::new(buf), 0);
    assert!(h.template_id() == 46 && h.schema_id() == 1);
    let d = fut::md_incremental_refresh_book_46_codec::decoder::MDIncrementalRefreshBook46Decoder::default().header(h, 0);
    let mut acc = d
        .transact_time()
        .wrapping_add(d.match_event_indicator().0 as u64);
    let mut e = d.no_md_entries_decoder();
    while e.advance().unwrap().is_some() {
        let mut p = match e.md_entry_px_decoder() {
            fut::Either::Right(p) => p,
            fut::Either::Left(_) => panic!(),
        };
        acc = acc.wrapping_add(p.mantissa().map_or(0, |v| v as u64));
        e = p.parent().unwrap();
        acc = acc
            .wrapping_add(e.md_entry_size().map_or(0, |v| v as u64))
            .wrapping_add(e.security_id() as u64)
            .wrapping_add(e.rpt_seq() as u64)
            .wrapping_add(e.number_of_orders().map_or(0, |v| v as u64))
            .wrapping_add(e.md_price_level() as u64)
            .wrapping_add(e.md_update_action() as u64)
            .wrapping_add(e.md_entry_type() as u64)
            .wrapping_add(e.tradeable_size().map_or(0, |v| v as u64));
    }
    let mut e = e.parent().unwrap().no_order_id_entries_decoder();
    while e.advance().unwrap().is_some() {
        acc = acc
            .wrapping_add(e.order_id())
            .wrapping_add(e.md_order_priority().unwrap_or(0))
            .wrapping_add(e.md_display_qty().map_or(0, |v| v as u64))
            .wrapping_add(e.reference_id().map_or(0, u64::from))
            .wrapping_add(e.order_update_action() as u64);
    }
    acc
}
#[inline(always)]
fn fbook_open(buf: &[u8]) -> Option<(u64, &[[u8; 32]], &[[u8; 24]])> {
    let (h, rest) = buf.split_first_chunk::<22>()?;
    if u16_at(h, 2) != 46 || u16_at(h, 4) != 1 || u16_at(h, 0) != 11 || u16_at(h, 19) != 32 {
        return None;
    }
    let (md, rest) = rest.split_at_checked(usize::from(h[21]) * 32)?;
    let (dim, rest) = rest.split_first_chunk::<8>()?;
    if u16_at(dim, 0) != 24 {
        return None;
    }
    let oid = rest.get(..usize::from(dim[7]) * 24)?;
    Some((
        u64::from_le_bytes(h[8..16].try_into().unwrap()).wrapping_add(u64::from(h[16])),
        md.as_chunks().0,
        oid.as_chunks().0,
    ))
}
#[inline(never)]
fn fbook_hand(buf: &[u8]) -> u64 {
    let (mut acc, md, oid) = fbook_open(buf).unwrap();
    for e in md {
        acc = acc.wrapping_add(md_hand(e));
    }
    for e in oid {
        acc = acc.wrapping_add(oid_hand(e));
    }
    acc
}
#[inline(never)]
fn fbook_zc(buf: &[u8]) -> u64 {
    let (mut acc, md, oid) = fbook_open(buf).unwrap();
    for e in <[MdEntryZ]>::ref_from_bytes(md.as_flattened()).unwrap() {
        acc = acc.wrapping_add(md_zc(e));
    }
    for e in <[OidEntryZ]>::ref_from_bytes(oid.as_flattened()).unwrap() {
        acc = acc.wrapping_add(oid_zc(e));
    }
    acc
}

// ANCHOR: dup
//duplicate test: is this frame's id newer than the last?
macro_rules! dup {
    ($name:ident, |$b:ident| $id:expr) => {
        #[inline(never)]
        fn $name($b: &[u8], last: &mut u64) -> u64 {
            let id = $id;
            if id <= *last {
                return 0;
            }
            *last = id;
            1
        }
    };
}
dup!(
    dup_depth_getter,
    |b| match se::DepthResponseDecoder::try_decode(b, 0) {
        Ok(d) => d.last_update_id() as u64,
        Err(_) => return 2,
    }
);
// ANCHOR_END: dup
dup!(dup_depth_any, |b| match se::AnyMessage::try_decode(b, 0) {
    Ok(se::AnyMessage::DepthResponse(d)) => d.last_update_id() as u64,
    Ok(se::AnyMessage::ExecutionReportEvent(d)) => d.execution_id() as u64,
    _ => return 2,
});
dup!(dup_depth_hand, |b| match depth_open(b) {
    Some((r, _)) => i64::from_le_bytes(r[0..8].try_into().unwrap()) as u64,
    None => return 2,
});
dup!(dup_depth_tool, |b| {
    let h = spot::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(spot::ReadBuf::new(b), 0);
    if h.template_id() != 200 || h.schema_id() != 3 {
        return 2;
    }
    spot::depth_response_codec::decoder::DepthResponseDecoder::default()
        .header(h, 0)
        .last_update_id() as u64
});
dup!(
    dup_exec_getter,
    |b| match se::ExecutionReportEventDecoder::try_decode(b, 0) {
        Ok(d) => d.execution_id() as u64,
        Err(_) => return 2,
    }
);
dup!(dup_exec_hand, |b| match exec_hand_open(b) {
    Some((r, _)) => i64::from_le_bytes(r[104..112].try_into().unwrap()) as u64,
    None => return 2,
});
// the id sits in the last entry of a group
dup!(
    dup_trades_getter,
    |b| match se::TradesResponseDecoder::try_decode(b, 0).and_then(|d| d.trades()) {
        Ok(g) => match g.entry_at(g.len().wrapping_sub(1)) {
            Ok(t) => t.id() as u64,
            Err(_) => return 2,
        },
        Err(_) => return 2,
    }
);
dup!(dup_trades_hand, |b| {
    let Some((h, rest)) = b.split_first_chunk::<16>() else {
        return 2;
    };
    if u16_at(h, 2) != 201 || u16_at(h, 4) != 3 || u16_at(h, 0) != 2 || u16_at(h, 10) != 42 {
        return 2;
    }
    let n = u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
    let Some(e) = rest.get(..n * 42) else {
        return 2;
    };
    let Some(e) = e.as_chunks::<42>().0.last() else {
        return 2;
    };
    u64::from_le_bytes(e[0..8].try_into().unwrap())
});

//order encode: 116-byte FIX-derived block
type OrderSrc = oe::NewOrderSingle514FixedFields;
#[inline(never)]
fn order_fixed(buf: &mut [u8], s: &OrderSrc) -> usize {
    oe::NewOrderSingle514Encoder::wrap_and_apply_header(buf, 0)
        .fixed(s)
        .encoded_length_with_header()
}
#[inline(never)]
fn order_hand(buf: &mut [u8], s: &OrderSrc) -> usize {
    let Some((h, rest)) = buf.split_first_chunk_mut::<8>() else {
        return 0;
    };
    let Some(b) = rest.first_chunk_mut::<116>() else {
        return 0;
    };
    h.copy_from_slice(&ORDER[..8]);
    order_hand_write(b, s);
    124
}
#[inline(never)]
fn order_zc(buf: &mut [u8], s: &OrderSrc) -> usize {
    let Some((h, rest)) = buf.split_first_chunk_mut::<8>() else {
        return 0;
    };
    let Some(b) = rest.first_chunk_mut::<116>() else {
        return 0;
    };
    h.copy_from_slice(&ORDER[..8]);
    *b = zerocopy::transmute!(order_zc_value(s));
    124
}
#[inline(never)]
fn order_tool(buf: &mut [u8], s: &OrderToolSrc) -> usize {
    let e = ord::new_order_single_514_codec::encoder::NewOrderSingle514Encoder::default()
        .wrap(ord::WriteBuf::new(buf), 8);
    let e = e.header(0).parent().unwrap();
    let e = order_tool_set!(e, s);
    ord::Encoder::get_limit(&e)
}

//execution report encode: block and six strings
struct ExecSrc {
    f: se::ExecutionReportEventFixedFields,
    t: [Vec<u8>; 6],
}
#[inline(never)]
fn exec_enc_fixed(buf: &mut [u8], s: &ExecSrc) -> usize {
    se::ExecutionReportEventEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&s.f)
        .symbol(&s.t[0])
        .unwrap()
        .client_order_id(&s.t[1])
        .unwrap()
        .orig_client_order_id(&s.t[2])
        .unwrap()
        .commission_asset(&s.t[3])
        .unwrap()
        .reject_reason(&s.t[4])
        .unwrap()
        .counter_symbol(&s.t[5])
        .unwrap()
        .encoded_length_with_header()
}
#[inline(always)]
fn put8(at: &mut &mut [u8], v: &[u8]) -> Option<()> {
    let n = u8::try_from(v.len()).ok()?;
    let (l, rest) = std::mem::take(at).split_first_mut()?;
    *l = n;
    let (d, rest) = rest.split_at_mut_checked(v.len())?;
    d.copy_from_slice(v);
    *at = rest;
    Some(())
}
#[inline(never)]
fn exec_enc_hand(buf: &mut [u8], s: &ExecSrc) -> usize {
    let total = buf.len();
    let Some((h, rest)) = buf.split_first_chunk_mut::<290>() else {
        return 0;
    };
    let (h, b) = h.split_first_chunk_mut::<8>().unwrap();
    h.copy_from_slice(&EXEC[..8]);
    exec_hand_write(b.first_chunk_mut::<282>().unwrap(), &s.f);
    let mut rest = rest;
    for t in &s.t {
        if put8(&mut rest, t).is_none() {
            return 0;
        }
    }
    total - rest.len()
}
#[inline(never)]
fn exec_enc_tool(buf: &mut [u8], s: &(ExecToolSrc, [Vec<u8>; 6])) -> usize {
    let e = spot::execution_report_event_codec::encoder::ExecutionReportEventEncoder::default()
        .wrap(spot::WriteBuf::new(buf), 8);
    let e = e.header(0).parent().unwrap();
    let (f, t) = s;
    let mut e = exec_tool_set!(e, f);
    let st = |i: usize| unsafe { std::str::from_utf8_unchecked(&t[i]) };
    e.symbol(st(0))
        .client_order_id(st(1))
        .orig_client_order_id(st(2))
        .commission_asset(st(3))
        .reject_reason(st(4))
        .counter_symbol(st(5));
    spot::Encoder::get_limit(&e)
}

//depth encode from an application's own levels
struct DepthSrc {
    id: i64,
    bids: Vec<(i64, i64)>,
    asks: Vec<(i64, i64)>,
}
macro_rules! depth_enc {
    ($name:ident, |$g:ident, $side:ident| $write:expr) => {
        #[inline(never)]
        fn $name(buf: &mut [u8], s: &DepthSrc) -> usize {
            se::DepthResponseEncoder::wrap_and_apply_header(buf, 0)
                .fixed(&se::DepthResponseFixedFields {
                    last_update_id: s.id,
                    price_exponent: -8,
                    qty_exponent: -8,
                })
                .bids(s.bids.len() as u32, |$g| {
                    let $side = &s.bids;
                    $write
                })
                .unwrap()
                .asks(s.asks.len() as u32, |$g| {
                    let $side = &s.asks;
                    $write
                })
                .unwrap()
                .encoded_length_with_header()
        }
    };
}
// ANCHOR: depth_enc_add
depth_enc!(depth_enc_add, |g, side| {
    for l in side {
        g.add(|e| {
            e.price(l.0).qty(l.1);
            Ok(())
        })?;
    }
    Ok(())
});
// ANCHOR_END: depth_enc_add
#[inline(never)]
fn depth_enc_from(buf: &mut [u8], s: &DepthSrc) -> usize {
    se::DepthResponseEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&se::DepthResponseFixedFields {
            last_update_id: s.id,
            price_exponent: -8,
            qty_exponent: -8,
        })
        .bids_from(s.bids.iter().map(|l| se::DepthResponseBidsEntry {
            price: l.0,
            qty: l.1,
        }))
        .unwrap()
        .asks_from(s.asks.iter().map(|l| se::DepthResponseAsksEntry {
            price: l.0,
            qty: l.1,
        }))
        .unwrap()
        .encoded_length_with_header()
}
#[inline(never)]
fn depth_enc_hand(buf: &mut [u8], s: &DepthSrc) -> usize {
    let total = buf.len();
    let Some((h, mut rest)) = buf.split_first_chunk_mut::<18>() else {
        return 0;
    };
    h[..8].copy_from_slice(&DEPTH[..8]);
    h[8..16].copy_from_slice(&s.id.to_le_bytes());
    h[16] = -8i8 as u8;
    h[17] = -8i8 as u8;
    for side in [&s.bids, &s.asks] {
        let Some((d, r)) = rest.split_first_chunk_mut::<6>() else {
            return 0;
        };
        d[0..2].copy_from_slice(&16u16.to_le_bytes());
        d[2..6].copy_from_slice(&(side.len() as u32).to_le_bytes());
        let Some((body, r)) = r.split_at_mut_checked(side.len() * 16) else {
            return 0;
        };
        for (e, l) in body.as_chunks_mut::<16>().0.iter_mut().zip(side) {
            e[0..8].copy_from_slice(&l.0.to_le_bytes());
            e[8..16].copy_from_slice(&l.1.to_le_bytes());
        }
        rest = r;
    }
    total - rest.len()
}
#[inline(never)]
fn depth_enc_tool(buf: &mut [u8], s: &DepthSrc) -> usize {
    use spot::depth_response_codec::encoder::{AsksEncoder, BidsEncoder, DepthResponseEncoder};
    let mut e = DepthResponseEncoder::default()
        .wrap(spot::WriteBuf::new(buf), 8)
        .header(0)
        .parent()
        .unwrap();
    e.last_update_id(s.id).price_exponent(-8).qty_exponent(-8);
    let mut g = e.bids_encoder(s.bids.len() as u32, BidsEncoder::default());
    for l in &s.bids {
        g.advance().unwrap();
        g.price(l.0).qty(l.1);
    }
    let mut g = g
        .parent()
        .unwrap()
        .asks_encoder(s.asks.len() as u32, AsksEncoder::default());
    for l in &s.asks {
        g.advance().unwrap();
        g.price(l.0).qty(l.1);
    }
    spot::Encoder::get_limit(&g.parent().unwrap())
}

pub fn dec(r: &mut Runner, name: &str, frame: &[u8], sum: u64, f: fn(&[u8]) -> u64) {
    assert_eq!(f(frame), sum, "{name}");
    let frame = frame.to_vec();
    r.arm(name, || f(black_box(&frame)));
}
fn dup(r: &mut Runner, name: &str, frame: &[u8], f: fn(&[u8], &mut u64) -> u64) {
    let mut last = 0;
    assert_eq!(
        (
            f(frame, &mut last),
            f(frame, &mut last),
            f(&frame[..9], &mut last)
        ),
        (1, 0, 2),
        "{name}: new, duplicate, cut"
    );
    let frame = frame.to_vec();
    r.arm(name, || f(black_box(&frame), black_box(&mut last)));
}
pub fn enc<S>(r: &mut Runner, name: &str, frame: &[u8], s: &S, f: fn(&mut [u8], &S) -> usize) {
    let mut buf = vec![0xAA; frame.len()];
    assert_eq!(f(&mut buf, s), frame.len(), "{name}");
    assert_eq!(buf, frame, "{name}");
    r.arm(name, || {
        let n = f(black_box(&mut buf), black_box(s));
        black_box(&buf);
        n as u64
    });
}

pub fn all(r: &mut Runner) {
    for (n, f) in [
        ("exec/read_all/hand", exec_all_hand as fn(&[u8]) -> u64),
        ("exec/read_all/zerocopy", exec_all_zc),
        ("exec/read_all/ergo_getters", exec_all_getters),
        ("exec/read_all/ergo_into", exec_all_into),
        ("exec/read_all/tool", exec_all_tool),
    ] {
        dec(r, n, &EXEC, EXEC_SUM, f);
    }
    let want = exec_state_hand(&EXEC);
    for (n, f) in [
        ("exec/order_state/hand", exec_state_hand as fn(&[u8]) -> u64),
        ("exec/order_state/ergo", exec_state_ergo),
        ("exec/order_state/tool", exec_state_tool),
    ] {
        dec(r, n, &EXEC, want, f);
    }
    for (n, f) in [
        ("depth/read/hand", depth_hand as fn(&[u8]) -> u64),
        ("depth/read/zerocopy", depth_zc),
        ("depth/read/ergo_getters", depth_getters),
        ("depth/read/ergo_into", depth_into),
        ("depth/read/ergo_unchecked", depth_unchecked),
        ("depth/read/tool", depth_tool),
    ] {
        dec(r, n, &DEPTH, DEPTH_SUM, f);
    }
    let (depth, mut a, mut b) = (DEPTH.to_vec(), [(0, 0); 64], [(0, 0); 64]);
    depth_copy_hand(&depth, &mut a);
    depth_copy_ergo(&depth, &mut b);
    assert!(a == b && a[51].1 != 0);
    r.arm("depth/copy/hand", || {
        depth_copy_hand(black_box(&depth), black_box(&mut a))
    });
    r.arm("depth/copy/ergo", || {
        depth_copy_ergo(black_box(&depth), black_box(&mut b))
    });
    for (n, f) in [
        ("trades/read/hand", trades_hand as fn(&[u8]) -> u64),
        ("trades/read/ergo_getters", trades_getters),
        ("trades/read/tool", trades_tool),
    ] {
        dec(r, n, &TRADES, TRADES_SUM, f);
    }
    for (n, f) in [
        ("fbook/read/hand", fbook_hand as fn(&[u8]) -> u64),
        ("fbook/read/zerocopy", fbook_zc),
        ("fbook/read/ergo_getters", fbook_getters),
        ("fbook/read/ergo_into", fbook_into),
        ("fbook/read/tool", fbook_tool),
    ] {
        dec(r, n, &FBOOK, FBOOK_SUM, f);
    }
    for (n, fr, f) in [
        (
            "dup/depth/hand",
            &DEPTH[..],
            dup_depth_hand as fn(&[u8], &mut u64) -> u64,
        ),
        ("dup/depth/ergo_getter", &DEPTH, dup_depth_getter),
        ("dup/depth/ergo_any_message", &DEPTH, dup_depth_any),
        ("dup/exec/hand", &EXEC, dup_exec_hand),
        ("dup/exec/ergo_getter", &EXEC, dup_exec_getter),
        ("dup/trades/hand", &TRADES, dup_trades_hand),
        ("dup/trades/ergo_getter", &TRADES, dup_trades_getter),
    ] {
        dup(r, n, fr, f);
    }
    {
        let (d, mut last) = (DEPTH.to_vec(), u64::MAX);
        r.arm("dup/depth/tool", || {
            dup_depth_tool(black_box(&d), black_box(&mut last))
        });
    }
    let o = order_src();
    enc(r, "order/write/hand", &ORDER, &o, order_hand);
    enc(r, "order/write/zerocopy", &ORDER, &o, order_zc);
    enc(r, "order/write/ergo_fixed", &ORDER, &o, order_fixed);
    enc(r, "order/write/tool", &ORDER, &order_tool_src(), order_tool);
    let t = || {
        let mut at = &EXEC[290..];
        std::array::from_fn::<Vec<u8>, 6, _>(|_| text8(&mut at).unwrap().to_vec())
    };
    let x = ExecSrc {
        f: exec_src(),
        t: t(),
    };
    enc(r, "exec/write/hand", &EXEC, &x, exec_enc_hand);
    enc(r, "exec/write/ergo_fixed", &EXEC, &x, exec_enc_fixed);
    enc(
        r,
        "exec/write/tool",
        &EXEC,
        &(exec_tool_src(), t()),
        exec_enc_tool,
    );
    let d = DepthSrc {
        id: 99_887_766,
        bids: a[..20].to_vec(),
        asks: a[32..52].to_vec(),
    };
    enc(r, "depth/write/hand", &DEPTH, &d, depth_enc_hand);
    enc(r, "depth/write/ergo_add", &DEPTH, &d, depth_enc_add);
    enc(r, "depth/write/ergo_from", &DEPTH, &d, depth_enc_from);
    enc(r, "depth/write/tool", &DEPTH, &d, depth_enc_tool);
}
