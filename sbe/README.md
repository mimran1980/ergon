# ergo-sbe

[![Crates.io](https://img.shields.io/crates/v/ergo-sbe)](https://crates.io/crates/ergo-sbe)
[![CI](https://github.com/mimran1980/ergon/actions/workflows/ci.yml/badge.svg)](https://github.com/mimran1980/ergon/actions/workflows/ci.yml)
[![API Docs](https://docs.rs/ergo-sbe/badge.svg)](https://docs.rs/ergo-sbe/)
[![Book](https://img.shields.io/badge/book-mimran1980.github.io%2Fergon-blue)](https://mimran1980.github.io/ergon/sbe/getting-started.html)

`ergo-sbe` generates Rust SBE codecs with compile-time wire-order enforcement,
closure-based groups, exact buffer sizing, and zero heap allocation on hot
paths. Wire compatibility with official SBE is claimed for the shapes the
dual-encode parity suite exercises (see the normative
[compatibility profile](https://github.com/mimran1980/ergon/blob/main/docs/SBE_COMPATIBILITY.md)),
not as an unqualified "implements every SBE edge case".

> **AI assistance.** Large parts of this project were written with heavy AI
> assistance. Humans directed the work, approved designs, and ran verification.
> Details: [AI assistance disclosure](https://mimran1980.github.io/ergon/project/ai-assistance.html).

## Quick example

It needs Rust 1.99 or newer. In `Cargo.toml`, `ergo-sbe` is a build dependency, and a
normal one for the `sbe_mod!` macro only:

```toml
[build-dependencies]
ergo-sbe = "0.1"

[dependencies]
ergo-sbe = "0.1"
```

One call in `build.rs` parses the schema, generates the codec and writes it into
`OUT_DIR`:

```rust,no_run
fn main() -> ergo_sbe::miette::Result<()> {
    ergo_sbe::generate(
        ergo_sbe::SchemaSource::file("schemas/messages.xml"),
        ergo_sbe::GenerationConfig::new("messages"),
    )?
    .write_to_out_dir()?;
    Ok(())
}
```

Add `ergo_sbe::sbe_mod!(messages);` and `use messages::*;` to your crate, then
encode and decode. For a message `Heartbeat` with one `uint32` field `seq`
([its schema](https://mimran1980.github.io/ergon/sbe/getting-started.html#2-write-a-schema)):

```rust
fn round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];
    let len = HeartbeatEncoder::try_wrap_and_apply_header(&mut buf, 0)?
        .fixed(&HeartbeatFixedFields { seq: 7 })
        .encoded_length_with_header();

    let heartbeat = HeartbeatDecoder::try_decode(&buf[..len], 0)?;
    assert_eq!(heartbeat.seq(), 7);
    Ok(())
}
```

A schema can also be inline XML: `SchemaSource::xml(text)`.

## What to call

| You have | Call |
|---|---|
| Bytes from the network | `try_decode`: a wrong id or a short header or fixed block is an `Err`. Groups and var-data are checked when you read them, or all at once by `verify` |
| A buffer to write into | `try_wrap_and_apply_header`: a short buffer is an `Err` |
| A buffer you know is good | `decode`, `wrap*`: a short buffer panics |
| A frame that passed both `try_decode` and `verify` | `unsafe decode_unchecked`. Each `*_unchecked` function has its own contract: `*_as_str_unchecked`, for one, also needs valid text, which `verify` does not test ([contracts](https://mimran1980.github.io/ergon/sbe/core-concepts/trust-boundary.html)) |
| A group to write from an iterator, or a message as one value | `<group>_from(iter)`, `<Message>Message { .. }.encode(buf)` ([page](https://mimran1980.github.io/ergon/sbe/feature-tour/iterator-groups.html)) |
| The bytes after the fixed block | `dec.get_metadata().remaining()` ([metadata](https://mimran1980.github.io/ergon/sbe/feature-tour/generated-code.html)) |

## Documentation

Upgrading? Read the
[changelog](https://github.com/mimran1980/ergon/blob/main/CHANGELOG.md) first: an
entry under Changed can need a change in your code.

The [ergon book](https://mimran1980.github.io/ergon/) is the full guide:

- [Getting started](https://mimran1980.github.io/ergon/sbe/getting-started.html): depend, generate, encode, decode
- [Feature tour](https://mimran1980.github.io/ergon/sbe/feature-tour.html): every feature, one link each
- [Core concepts](https://mimran1980.github.io/ergon/sbe/core-concepts.html): trust boundary, wire order, buffer sizing
- [Configuration](https://mimran1980.github.io/ergon/sbe/configuration.html): conversions, domain types, hooks
- [Recipes](https://mimran1980.github.io/ergon/sbe/recipes.html): Aeron `try_claim`, DTOs, timestamps
- [SBE over Aeron](https://mimran1980.github.io/ergo-aeron/docs/sbe.html): a small program with ergo-aeron that sends with `try_claim` and decodes in place
- [Benchmarks](https://mimran1980.github.io/ergon/sbe/benchmarks.html): figures, method and gates
- [Samples](https://mimran1980.github.io/ergon/samples/overview.html): start with the feature tour

What is wire compatible, and what is not (normative):
[`docs/SBE_COMPATIBILITY.md`](https://github.com/mimran1980/ergon/blob/main/docs/SBE_COMPATIBILITY.md).

## API reference

[docs.rs/ergo-sbe](https://docs.rs/ergo-sbe/): generated Rustdoc for the published crate.

## License

Apache-2.0.
