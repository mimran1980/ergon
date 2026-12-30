//! One table of codecs over the same frames: ergo-sbe, sbe-tool Rust, zerocopy and hand-written code.
//! `ARM=<name> COUNT=<n>` runs one arm n times (Callgrind); no `COUNT` times every arm.
#![allow(warnings, clippy::all)]
mod arms;
mod enum_arms;
#[path = "../generated/fields.rs"]
mod fields;
ergo_sbe::sbe_mod!(spot_ergo);
ergo_sbe::sbe_mod!(fut_ergo);
ergo_sbe::sbe_mod!(ord_ergo);
ergo_sbe::sbe_mod!(fills_ergo);
mod fills_arms;
use std::hint::black_box;

pub struct Runner {
    count: Option<u64>,
    arm: Option<String>,
    samples: usize,
    batch: u32,
}

#[inline(always)]
fn fence() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("isb", options(nostack, preserves_flags))
    };
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_mm_lfence()
    };
}

impl Runner {
    pub fn arm(&mut self, name: &str, mut op: impl FnMut() -> u64) {
        if self.arm.as_deref().is_some_and(|a| a != name) {
            return;
        }
        if let Some(n) = self.count {
            for _ in 0..n {
                black_box(op());
            }
            println!("ran {name}");
            return;
        }
        for _ in 0..200_000 {
            black_box(op());
        }
        let mut ns: Vec<f64> = (0..self.samples)
            .map(|_| {
                // ANCHOR: timed_batch
                fence();
                let t = std::time::Instant::now();
                fence();
                for _ in 0..self.batch {
                    black_box(op());
                }
                fence();
                t.elapsed().as_nanos() as f64 / f64::from(self.batch)
                // ANCHOR_END: timed_batch
            })
            .collect();
        ns.sort_by(f64::total_cmp);
        let q = |p: f64| ns[((ns.len() as f64 * p) as usize).min(ns.len() - 1)];
        println!(
            "{name}\t{}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.3}",
            ns.len() as u64 * u64::from(self.batch),
            ns[0],
            q(0.5),
            q(0.99),
            q(0.9999),
            ns[ns.len() - 1]
        );
    }
}

fn main() {
    let get = |k: &str| std::env::var(k).ok();
    let mut r = Runner {
        count: get("COUNT").map(|n| n.parse().unwrap()),
        arm: get("ARM"),
        samples: get("SAMPLES").map_or(50_000, |n| n.parse().unwrap()),
        batch: get("BATCH").map_or(1_000, |n| n.parse().unwrap()),
    };
    if r.count.is_none() {
        println!("arm\tn\tmin\tp50\tp99\tp99.99\tmax");
    }
    r.arm("clock/empty", || 0);
    arms::all(&mut r);
    fills_arms::all(&mut r);
    enum_arms::all(&mut r);
}
