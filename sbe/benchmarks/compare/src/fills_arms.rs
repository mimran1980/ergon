//! Ten fills, each a 24-byte block and three strings whose lengths are known only at run time.
use crate::arms::{dec, enc, mix, u16_at};
use crate::{Runner, fills_ergo as fe};
use std::hint::black_box;

struct Fill {
    ts: u64,
    price: i64,
    qty: i64,
    text: [Vec<u8>; 3],
}
struct Src {
    seq: u64,
    fills: Vec<Fill>,
}
fn src() -> Src {
    Src {
        seq: 99,
        fills: (0..10)
            .map(|i| Fill {
                ts: 1_700_000_000_000 + i,
                price: 50_000 + i as i64,
                qty: 3 + i as i64,
                text: [
                    format!("T{i:08}").into_bytes(),
                    format!("B-{i:010}").into_bytes(),
                    format!("S-{i:010}").into_bytes(),
                ],
            })
            .collect(),
    }
}
fn reference(s: &Src) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [8u16, 1, 721, 0] {
        b.extend(v.to_le_bytes());
    }
    b.extend(s.seq.to_le_bytes());
    b.extend(24u16.to_le_bytes());
    b.extend(10u16.to_le_bytes());
    for f in &s.fills {
        b.extend(f.ts.to_le_bytes());
        b.extend(f.price.to_le_bytes());
        b.extend(f.qty.to_le_bytes());
        for t in &f.text {
            b.extend((t.len() as u16).to_le_bytes());
            b.extend(t);
        }
    }
    b
}
fn sum(s: &Src) -> u64 {
    s.fills.iter().fold(s.seq, |a, f| {
        f.text.iter().fold(
            a.wrapping_add(f.ts)
                .wrapping_add(f.price as u64)
                .wrapping_add(f.qty as u64),
            |a, t| mix(a, t),
        )
    })
}
#[inline(never)]
fn w_add(buf: &mut [u8], s: &Src) -> usize {
    fe::TradesEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&fe::TradesFixedFields { seq: s.seq })
        .fills(s.fills.len() as u16, |g| {
            for f in &s.fills {
                g.add(|mut e| {
                    e.ts(f.ts).price(f.price).qty(f.qty);
                    e.id(&f.text[0])?
                        .buyer_order_id(&f.text[1])?
                        .seller_order_id(&f.text[2])
                })?;
            }
            Ok(())
        })
        .unwrap()
        .encoded_length_with_header()
}
#[cfg(not(feature = "base"))]
#[inline(never)]
fn w_struct(buf: &mut [u8], s: &Src) -> usize {
    fe::TradesEncoder::wrap_and_apply_header(buf, 0)
        .fixed(&fe::TradesFixedFields { seq: s.seq })
        .fills(s.fills.len() as u16, |g| {
            for f in &s.fills {
                g.add_struct(&fe::FillsEntry {
                    ts: f.ts,
                    price: f.price,
                    qty: f.qty,
                    id: &f.text[0],
                    buyer_order_id: &f.text[1],
                    seller_order_id: &f.text[2],
                })?;
            }
            Ok(())
        })
        .unwrap()
        .encoded_length_with_header()
}
#[inline(always)]
fn head<'a>(buf: &'a mut [u8], s: &Src) -> Option<&'a mut [u8]> {
    let (h, rest) = buf.split_first_chunk_mut::<20>()?;
    h[..8].copy_from_slice(&[8, 0, 1, 0, 209, 2, 0, 0]);
    h[8..16].copy_from_slice(&s.seq.to_le_bytes());
    h[16..18].copy_from_slice(&24u16.to_le_bytes());
    h[18..20].copy_from_slice(&(s.fills.len() as u16).to_le_bytes());
    Some(rest)
}
/// One bounds test for each piece.
#[inline(never)]
fn w_hand(buf: &mut [u8], s: &Src) -> usize {
    let total = buf.len();
    let Some(mut rest) = head(buf, s) else {
        return 0;
    };
    for f in &s.fills {
        let Some((b, mut at)) = rest.split_first_chunk_mut::<24>() else {
            return 0;
        };
        b[0..8].copy_from_slice(&f.ts.to_le_bytes());
        b[8..16].copy_from_slice(&f.price.to_le_bytes());
        b[16..24].copy_from_slice(&f.qty.to_le_bytes());
        for t in &f.text {
            let Ok(n) = u16::try_from(t.len()) else {
                return 0;
            };
            let Some((l, r)) = at.split_first_chunk_mut::<2>() else {
                return 0;
            };
            *l = n.to_le_bytes();
            let Some((d, r)) = r.split_at_mut_checked(t.len()) else {
                return 0;
            };
            d.copy_from_slice(t);
            at = r;
        }
        rest = at;
    }
    total - rest.len()
}
#[inline(always)]
unsafe fn put(at: *mut u8, v: &[u8]) -> *mut u8 {
    unsafe {
        at.cast::<[u8; 2]>().write((v.len() as u16).to_le_bytes());
        let (to, n, from) = (at.add(2), v.len(), v.as_ptr());
        if (4..=15).contains(&n) {
            let (last, inner) = (n - 4, n / 8 * 4);
            for o in [0, inner, last - inner, last] {
                from.add(o).copy_to_nonoverlapping(to.add(o), 4);
            }
        } else {
            from.copy_to_nonoverlapping(to, n);
        }
        to.add(n)
    }
}
/// One bounds test and one length test for each entry, then straight writes.
#[inline(never)]
fn w_hand_once(buf: &mut [u8], s: &Src) -> usize {
    let total = buf.len();
    let Some(mut rest) = head(buf, s) else {
        return 0;
    };
    for f in &s.fills {
        let [a, b, c] = &f.text;
        if (a.len() | b.len() | c.len()) > 0xffff {
            return 0;
        }
        let Some((e, r)) = rest.split_at_mut_checked(30 + a.len() + b.len() + c.len()) else {
            return 0;
        };
        rest = r;
        unsafe {
            let p = e.as_mut_ptr();
            p.cast::<[u8; 8]>().write(f.ts.to_le_bytes());
            p.add(8).cast::<[u8; 8]>().write(f.price.to_le_bytes());
            p.add(16).cast::<[u8; 8]>().write(f.qty.to_le_bytes());
            put(put(put(p.add(24), a), b), c);
        }
    }
    total - rest.len()
}
#[inline(never)]
fn w_tool(buf: &mut [u8], s: &Src) -> usize {
    use fills::trades_codec::encoder::{FillsEncoder, TradesEncoder};
    let mut e = TradesEncoder::default()
        .wrap(fills::WriteBuf::new(buf), 8)
        .header(0)
        .parent()
        .unwrap();
    e.seq(s.seq);
    let mut g = e.fills_encoder(s.fills.len() as u16, FillsEncoder::default());
    let st = |t: &'_ Vec<u8>| -> &'static str {
        unsafe { std::mem::transmute(std::str::from_utf8_unchecked(t)) }
    };
    for f in &s.fills {
        g.advance().unwrap();
        g.ts(f.ts)
            .price(f.price)
            .qty(f.qty)
            .id(st(&f.text[0]))
            .buyer_order_id(st(&f.text[1]))
            .seller_order_id(st(&f.text[2]));
    }
    fills::Encoder::get_limit(&g.parent().unwrap())
}
#[inline(never)]
fn r_getters(buf: &[u8]) -> u64 {
    let d = fe::TradesDecoder::try_decode(buf, 0).unwrap();
    let mut a = d.seq();
    for e in d.fills().unwrap() {
        let e = e.unwrap();
        a = a
            .wrapping_add(e.ts())
            .wrapping_add(e.price() as u64)
            .wrapping_add(e.qty() as u64);
        a = mix(
            mix(mix(a, e.id().unwrap()), e.buyer_order_id().unwrap()),
            e.seller_order_id().unwrap(),
        );
    }
    a
}
#[inline(never)]
fn r_into(buf: &[u8]) -> u64 {
    let d = fe::TradesDecoder::try_decode(buf, 0).unwrap();
    let mut a = d.seq();
    let _ = black_box(
        d.into_fills(|e| -> Result<_, fe::sbe_rt::DecodeError> {
            a = a
                .wrapping_add(e.ts())
                .wrapping_add(e.price() as u64)
                .wrapping_add(e.qty() as u64);
            let (v, e) = e.into_id()?;
            a = mix(a, v);
            let (v, e) = e.into_buyer_order_id()?;
            a = mix(a, v);
            let (v, e) = e.into_seller_order_id()?;
            a = mix(a, v);
            Ok(e)
        })
        .unwrap(),
    );
    a
}
#[inline(never)]
fn r_hand(buf: &[u8]) -> u64 {
    let (h, mut at) = buf.split_first_chunk::<20>().unwrap();
    assert!(h[..8] == [8, 0, 1, 0, 209, 2, 0, 0] && u16_at(h, 16) == 24);
    let mut a = u64::from_le_bytes(h[8..16].try_into().unwrap());
    for _ in 0..u16_at(h, 18) {
        let (b, mut r) = at.split_first_chunk::<24>().unwrap();
        for i in 0..3 {
            a = a.wrapping_add(u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()));
        }
        for _ in 0..3 {
            let (n, t) = r.split_first_chunk::<2>().unwrap();
            let (v, t) = t.split_at(usize::from(u16::from_le_bytes(*n)));
            a = mix(a, v);
            r = t;
        }
        at = r;
    }
    a
}
#[inline(never)]
fn r_tool(buf: &[u8]) -> u64 {
    let h = fills::message_header_codec::decoder::MessageHeaderDecoder::default()
        .wrap(fills::ReadBuf::new(buf), 0);
    assert!(h.template_id() == 1 && h.schema_id() == 721);
    let d = fills::trades_codec::decoder::TradesDecoder::default().header(h, 0);
    let mut a = d.seq();
    let mut g = d.fills_decoder();
    while g.advance().unwrap().is_some() {
        a = a
            .wrapping_add(g.ts())
            .wrapping_add(g.price() as u64)
            .wrapping_add(g.qty() as u64);
        let c = g.id_decoder();
        a = mix(a, g.id_slice(c));
        let c = g.buyer_order_id_decoder();
        a = mix(a, g.buyer_order_id_slice(c));
        let c = g.seller_order_id_decoder();
        a = mix(a, g.seller_order_id_slice(c));
    }
    a
}
pub fn all(r: &mut Runner) {
    let s = src();
    let frame = reference(&s);
    for (n, f) in [
        ("fills/write/hand", w_hand as fn(&mut [u8], &Src) -> usize),
        ("fills/write/hand_once", w_hand_once),
        ("fills/write/ergo_add", w_add),
        ("fills/write/tool", w_tool),
    ] {
        enc(r, n, &frame, &s, f);
    }
    #[cfg(not(feature = "base"))]
    enc(r, "fills/write/ergo_add_struct", &frame, &s, w_struct);
    for (n, f) in [
        ("fills/read/hand", r_hand as fn(&[u8]) -> u64),
        ("fills/read/ergo_getters", r_getters),
        ("fills/read/ergo_into", r_into),
        ("fills/read/tool", r_tool),
    ] {
        dec(r, n, &frame, sum(&s), f);
    }
}
