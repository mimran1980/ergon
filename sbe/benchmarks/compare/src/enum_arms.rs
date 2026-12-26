//! Which way to turn a wire byte into a sparse enum (`0 1 E F J w x`): the generated `match`, a bit test, or a
//! 256-entry table. 64 values are converted and stored; `one` repeats a value, `mixed` is an order no predictor learns.
use crate::Runner;
use crate::fut_ergo::MDEntryTypeBook as E;
use std::hint::black_box;

const BITS: [u64; 4] = {
    let mut b = [0u64; 4];
    let v = *b"01EFJwx";
    let mut i = 0;
    while i < 7 {
        b[(v[i] >> 6) as usize] |= 1 << (v[i] & 63);
        i += 1;
    }
    b
};
static TABLE: [E; 256] = {
    let mut t = [E::NullVal; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = E::from_raw(i as u8);
        i += 1;
    }
    t
};
#[inline(always)]
fn bits(v: u8) -> E {
    if (BITS[usize::from(v >> 6)] >> (v & 63)) & 1 == 1 {
        E::from_raw(v)
    } else {
        E::NullVal
    }
}

macro_rules! arm {
    ($name:ident, $f:expr) => {
        #[inline(never)]
        fn $name(raw: &[u8; 64], out: &mut [E; 64]) {
            for (o, r) in out.iter_mut().zip(raw) {
                *o = $f(*r);
            }
        }
    };
}
arm!(by_match, E::from_raw);
arm!(by_bits, bits);
arm!(by_table, |v| TABLE[usize::from(v)]);

pub fn all(r: &mut Runner) {
    let mut x = 0x9E37_79B9_7F4A_7C15_u64;
    let mixed: Vec<[u8; 64]> = (0..256)
        .map(|_| {
            std::array::from_fn(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                b"010101EF"[(x >> 40) as usize % 8]
            })
        })
        .collect();
    let one = vec![[b'0'; 64]; 256];
    for (kind, frames) in [("one", &one), ("mixed", &mixed)] {
        for (name, f) in [
            ("match", by_match as fn(&[u8; 64], &mut [E; 64])),
            ("bits", by_bits),
            ("table", by_table),
        ] {
            let mut out = [E::NullVal; 64];
            f(&frames[7], &mut out);
            assert!(out.iter().zip(&frames[7]).all(|(e, r)| *e as u8 == *r));
            let mut i = 0;
            r.arm(&format!("enum/{kind}/{name}"), || {
                i = (i + 1) & 255;
                f(black_box(&frames[i]), &mut out);
                black_box(&out);
                out[3] as u64
            });
        }
    }
}
