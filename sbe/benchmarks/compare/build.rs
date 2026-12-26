//! ergo-sbe's codecs for the four schemas `gen_arms.py` cut.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["spot", "fut", "ord", "fills"] {
        let schema = format!("generated/schemas/{name}.xml");
        let config = ergo_sbe::GenerationConfig::new(format!("{name}_ergo"));
        ergo_sbe::generate(std::path::Path::new(&schema), config)?.write_to_out_dir()?;
        println!("cargo::rerun-if-changed={schema}");
    }
    Ok(())
}
