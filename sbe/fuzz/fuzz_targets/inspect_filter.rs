//! The `sbe-inspect` filter over any bytes, in both input modes, into a pipe
//! and onto a terminal: it never panics, and into a pipe, input it recognises
//! none of comes out unchanged.
//!
//! Input: one byte of settings (bit 0 lines mode, bit 1 terminal, bits 2-3
//! the format), then the bytes to filter, read in pieces of at most 7 bytes so
//! the stream path runs. The catalogue is the car schema.
#![no_main]

use std::io::Read;
use std::sync::OnceLock;

use ergo_sbe_inspect::Catalogue;
use ergo_sbe_inspect::filter::{self, Format, Input, Options};
use libfuzzer_sys::fuzz_target;

const CAR: &str = include_str!("../../tests/fixtures/schemas/car.xml");

fn car() -> Option<&'static Catalogue> {
    static CATALOGUE: OnceLock<Option<Catalogue>> = OnceLock::new();
    CATALOGUE
        .get_or_init(|| Catalogue::builder().xml("car", CAR).ok()?.build().ok())
        .as_ref()
}

/// Hands out at most 7 bytes per read.
struct Trickle<'d>(&'d [u8]);

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.len().min(buf.len()).min(7);
        let (head, tail) = self.0.split_at(n);
        buf[..n].copy_from_slice(head);
        self.0 = tail;
        Ok(n)
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(catalogue) = car() else {
        return;
    };
    let Some((&settings, bytes)) = data.split_first() else {
        return;
    };
    let lines = settings & 1 != 0;
    let options = Options {
        format: match (settings >> 2) & 3 {
            0 => Format::Compact,
            1 => Format::Pretty,
            _ => Format::Json,
        },
        input: if lines { Input::Lines } else { Input::Bin },
        terminal: settings & 2 != 0,
        max_buffer: 4096,
        ..Options::default()
    };
    let mut out = Vec::new();
    let Ok(outcome) = filter::run(catalogue, &options, Trickle(bytes), &mut out) else {
        return;
    };
    if options.terminal {
        // A terminal gets UTF-8 with no control character but newline, tab
        // and a carriage return ending a line (a CRLF log line is kept):
        // nothing it could act on.
        let text = std::str::from_utf8(&out).expect("terminal output is UTF-8");
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let line_end = c == '\r' && chars.peek() == Some(&'\n');
            assert!(
                !c.is_control() || matches!(c, '\n' | '\t') || line_end,
                "a control character reached the terminal"
            );
        }
        return;
    }
    let pieces = if lines {
        // Lines longer than max_buffer are read in max_buffer pieces.
        bytes
            .split_inclusive(|&b| b == b'\n')
            .map(|l| l.len().div_ceil(4096))
            .sum::<usize>()
    } else {
        bytes.len()
    };
    if outcome.unrecognised == pieces as u64 {
        assert_eq!(out, bytes, "nothing recognised, yet the output changed");
    }
});
