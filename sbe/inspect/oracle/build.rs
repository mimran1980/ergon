//! Generate the oracle codecs for ergo-sbe-inspect's tests into `OUT_DIR`.
//!
//! Every schema is public: the car example, Aeron's cluster codecs, the
//! exchange sample's normalized schema and a synthetic big-endian schema with
//! a custom header. Build scripts may fail the build on a bad schema.
#![allow(clippy::all, clippy::pedantic, clippy::nursery, clippy::restriction)]

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let repo = manifest_dir.join("../../..");
    for (schema, module) in [
        (repo.join("sbe/tests/fixtures/schemas/car.xml"), "car"),
        (
            repo.join("cluster/schemas/aeron-cluster-codecs.xml"),
            "cluster",
        ),
        (
            repo.join("samples/exchange-example/schemas/normalized-app.xml"),
            "normalized",
        ),
        (
            repo.join("sbe/inspect/tests/fixtures/be-order.xml"),
            "be_order",
        ),
    ] {
        ergo_sbe::generate(
            ergo_sbe::SchemaSource::file(&schema),
            ergo_sbe::GenerationConfig::new(module),
        )?
        .write_to_out_dir()?;
    }
    Ok(())
}
