# Composite layout and endianness

A composite groups fields into one fixed-size wire value. The `Engine`
example holds `N` bytes in schema order. On this little-endian (LE) wire,
the least significant byte comes first. A big-endian (BE) schema reverses
that order for each number. Borrow a view for individual fields or copy
the wire image when you need to keep the value.

| Operation or representation | How ergo-sbe handles it | Effect on layout or access |
|----------|--------------------|-------------------------|
| Wire image | `#[repr(transparent)] pub struct Engine(pub [u8; 10])`: the value *is* the on-wire bytes | `#[repr(C)]` native fields insert alignment padding; SBE is packed and may be unaligned |
| **Accessors** | `from_le_bytes` / `to_le_bytes` at schema offsets | Native loads break big-endian schemas and unaligned safety |
| **Flyweight** | `EngineDecoder { buf, offset }` reads in place | Default decode path |
| **Eager value** | `engine_value()` copies the `N`-byte image once | Still not field-by-field re-pack; `.0` is the wire block |
| **Encode** | Writer copies `engine.0` into the frame | Same image the decoder reads back |

On LE hosts, `from_le_bytes` lowers to a load. The generator also emits

```rust,ignore
const _: () = assert!(core::mem::size_of::<Engine>() == 10);
```

so the Rust type size is locked to the wire size.

<div class="ergon-anim" data-anim="composite-wire-image" data-title="Composites are their wire bytes"></div>

*Animation, in words:* the feature-tour `Engine` packs `capacity` (2 bytes),
`numCylinders`, a 3-byte manufacturer code, `efficiency`, `boosterEnabled`
and a 2-byte `Booster` into 10 bytes; the constants `maxRpm` and `fuel` take
none. `Engine.0` holds those bytes (`d0 07 04 31 32 33 23 01 4e c8` in the
test fixture), and `capacity()` reads bytes 0–1 with `from_le_bytes` (2000);
a big-endian schema would store `07 d0` and use `from_be_bytes`. A
`#[repr(C)]` `Engine` happens to have the same offsets but needs 2-byte
alignment, so a `#[repr(C)]` Car block pads before it: `engine` moves from
byte 35 to 36 and the block grows from 45 to 48 bytes, so an overlay would
read `capacity` from `07 04` (1031). The encoder copies
`engine.0` to frame bytes 43–52 (header 8 + 35, an odd offset); the
flyweight `EngineDecoder` reads `capacity` from bytes 43–44 in place, and
`engine_value()` copies all 10. Sizes and offsets come from the generated
code and `composite_layout_test`; the big-endian bytes are illustrative.

`*FixedFields` is an application struct used to fill the fixed block in one
call. It is not a zero-copy overlay; `.fixed(&…)` writes each field with
endian conversion.

`layout_access_bench` reads a mid-block field from a borrowed view, a byte
array already in hand and a packed struct. The reported costs were similar.
Copying the whole composite first cost more. The `zerocopy` traits
`FromBytes` and `IntoBytes` showed no speed gain over the borrowed read.
The host and numeric estimates are absent here. Use the layout to choose.

| You need… | Use |
|-----------|-----|
| One or a few fields on the hot path | Borrow a flyweight (`EngineDecoder`) to read directly from the frame |
| One composite in raw bytes, with no message decoder | `EngineDecoder::try_wrap(buf, offset)?`: checks that the whole composite fits, then reads in place |
| Keep the composite after releasing the buffer | `*_value()` copies `N` bytes once into `Engine([u8; N])` |
| Build a composite value | `Engine::new(..)`: each optional number or `char` takes `Option<T>` (`None` writes the schema's null value), matching its accessor. An enum member takes the enum, `NullVal` for null |
| Hand-written `repr(C, packed)` for speed | Avoid it. A reference to an unaligned field can cause undefined behaviour |

We do not generate packed field structs: packing, unaligned references,
big-endian schemas, enums/sets/nested composites. The transparent wire image
is the portable form that already optimizes to the packed load on LE.

`encode_style_bench` compares `.fixed(&CarFixedFields{…})` with individual
setters. They had similar costs after inlining. Choose `.fixed` so that the
compiler checks completeness. Building a big-endian image on a little-endian
host requires byte swaps for multi-byte fields. Copying a ready image uses
the same operation for either order.

[`composite_layout_test`](https://github.com/mimran1980/ergon/blob/main/sbe/tests/composite_layout_test.rs) ·
[`layout_access_bench`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/layout_access_bench.rs) ·
[`encode_style_bench`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/encode_style_bench.rs).
Read live Criterion output; do not quote numbers from this page.
