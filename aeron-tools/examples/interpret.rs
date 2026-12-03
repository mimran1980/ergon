//! Read a message with converters compiled in.
//!
//! A program of your own can say what its values mean, without a
//! converters file: build an [`Interpreter`] with the converters you need and
//! give it to the reader.
//!
//! Run it with `cargo run -p ergo-aeron-tools --example interpret`.

use std::error::Error;

use ergo_aeron_tools::interpret::{Interpreter, builtin};
use ergo_sbe_inspect::{Catalogue, Framing, Inspector, Reading};

/// A schema with a timestamp, a price and a rate.
const SCHEMA: &str = r#"<messageSchema package="demo" id="9" version="0">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="Price" primitiveType="int64"/>
  </types>
  <message name="Trade" id="1">
    <field name="ts" id="2" type="int64"/>
    <field name="price" id="3" type="Price"/>
    <field name="spread_bps" id="4" type="int64"/>
  </message>
</messageSchema>"#;

/// The bytes of one trade.
fn trade() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&24u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&9u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1_764_547_200_000_000_000i64.to_le_bytes());
    bytes.extend_from_slice(&123_450_000_000i64.to_le_bytes());
    bytes.extend_from_slice(&25i64.to_le_bytes());
    bytes
}

fn main() -> Result<(), Box<dyn Error>> {
    // The converters, compiled in.
    let interpreter = Interpreter::builder()
        .convert_type("Price", builtin::scaled(-8))
        .convert_field("Trade", "ts", builtin::epoch_ns())
        .convert_name_suffix("_bps", builtin::bps())
        .build();

    let catalogue = Catalogue::builder().xml("demo", SCHEMA)?.build()?;
    let bytes = trade();
    let reading = Inspector::new(&catalogue)
        .with_framing(Framing::Single)
        .inspect(&bytes);
    let Reading::Message(message) = reading else {
        return Err("the bytes are not a message".into());
    };

    for (path, meaning) in interpreter.interpret(&message) {
        println!("{path}: {}", meaning.text());
    }
    Ok(())
}
