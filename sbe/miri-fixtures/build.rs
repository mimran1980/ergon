fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (schema, module) in [
        ("schemas/little-endian.xml", "little_endian"),
        ("schemas/big-endian.xml", "big_endian"),
        ("schemas/nested.xml", "nested"),
        ("schemas/zero-length-header.xml", "zero_length_header"),
        ("schemas/setters.xml", "setters"),
    ] {
        let schema = manifest_dir.join(schema);
        ergo_sbe::generate(
            ergo_sbe::SchemaSource::file(&schema),
            ergo_sbe::GenerationConfig::new(module),
        )?
        .write_to(&output)?;
        println!("cargo::rerun-if-changed={}", schema.display());
    }
    // Optional fields past a short block, with every surface that reads them.
    let schema = manifest_dir.join("../tests/fixtures/schemas/optional-tail-extent.xml");
    ergo_sbe::generate(
        ergo_sbe::SchemaSource::file(&schema),
        ergo_sbe::GenerationConfig::new("optional_tail")
            .with_null_as_option(ergo_sbe::ConversionSelector::named_type("Wide"))
            .with_domain_objects(ergo_sbe::DomainVarData::Bytes)
            .with_validate(true),
    )?
    .write_to(&output)?;
    println!("cargo::rerun-if-changed={}", schema.display());
    Ok(())
}
