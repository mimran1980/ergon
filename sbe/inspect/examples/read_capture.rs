//! Read a capture with a schema directory and print what it holds.
//!
//! `cargo run -p ergo-sbe-inspect --example read_capture -- <schema file or dir> <capture file>`

use std::error::Error;

use ergo_sbe_inspect::{Catalogue, Inspector};

// ANCHOR: read
fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let (schemas, capture) = (
        args.get(1).ok_or("schema path")?,
        args.get(2).ok_or("capture path")?,
    );
    let catalogue = Catalogue::builder().path(schemas)?.build()?;
    let bytes = std::fs::read(capture)?;
    print!("{}", Inspector::new(&catalogue).inspect(&bytes).pretty());
    Ok(())
}
// ANCHOR_END: read
