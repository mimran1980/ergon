# Getting started

This page takes an empty directory to a message encoded and decoded. It needs
Rust 1.99 or newer.

## 1. Create the crate

```sh
cargo new sbe-hello
cd sbe-hello
cargo add --build ergo-sbe
mkdir schemas
```

`ergo-sbe` is a build dependency only: the generated code does not link it.

## 2. Write a schema

Save this as `schemas/messages.xml`. Every schema needs the `messageHeader`
composite, which goes in front of each message.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
                   package="hello" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <sbe:message name="Heartbeat" id="1">
    <field name="seq" id="1" type="uint32"/>
  </sbe:message>
</sbe:messageSchema>
```

## 3. Generate the codec

Save this as `build.rs`, beside `Cargo.toml`:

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

Cargo runs it before it compiles the crate, and again when the schema changes.
A mistake in the schema fails the build and shows
[the line that is wrong](getting-started/error-diagnostics.md).

## 4. Encode and decode

Replace `src/main.rs` with these two parts. The first includes the generated
module, which has the name you gave `GenerationConfig::new`:

```rust,ignore
#[allow(unused, clippy::all)] // you will not call everything it generates
mod messages {
    include!(concat!(env!("OUT_DIR"), "/messages.rs"));
}
use messages::*;
```

The second uses it:

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Encode. The length is a constant, so the buffer is exact and on the stack.
    let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];
    let len = HeartbeatEncoder::try_wrap_and_apply_header(&mut buf, 0)?
        .fixed(&HeartbeatFixedFields { seq: 7 })
        .encoded_length_with_header();

    // Decode. A short buffer or another message's id is an `Err`.
    let heartbeat = HeartbeatDecoder::try_decode(&buf[..len], 0)?;
    println!("{len} bytes, seq {}", heartbeat.seq());
    Ok(())
}
```

```text
$ cargo run
12 bytes, seq 7
```

The example writes a 12-byte frame (8-byte header and 4-byte sequence number)
and reads back `seq = 7`. This checks one fixed-size message in memory. Use
the next example for a repeating group and text.

## Next

| Next task | Guide or reference |
|---|---|
| A complete schema to start yours from: an enum, flags, an optional price, a group and a text | [Encode and decode](getting-started/encode-decode.md) |
| To add a field later | [Change a schema](getting-started/change-schema.md) |
| The whole message as one expression | [Method chaining](getting-started/method-chaining.md) |
| The generated code where your editor can open it | [Generate in build.rs](getting-started/generate.md) |
| A shorter include, or other dependency set-ups | [Depend on the generator](getting-started/depend.md), [Include generated code](getting-started/include.md) |
| Several schemas | [Multi-schema patterns](getting-started/multi-schema.md) |
| To move from sbe-tool | [Coming from sbe-tool](getting-started/from-sbe-tool.md) |
| To upgrade | [Changelog](https://github.com/mimran1980/ergon/blob/main/CHANGELOG.md) |
