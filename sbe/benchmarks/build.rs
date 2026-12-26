//! Generate the ergon Car codec on-the-fly from the example schema so
//! benchmarks always measure the latest `codegen`. Also generates the
//! large-composite layout-access codec used by `layout_access_bench`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

/// Generate one schema's codec into `OUT_DIR`.
fn write(
    schema: &Path,
    config: ergo_sbe::GenerationConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    ergo_sbe::generate(schema, config)?.write_to_out_dir()?;
    Ok(())
}

fn generate_versioned_l3(sbe_root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let schema = sbe_root.join("tests/fixtures/schemas/versioned-l3-v3.xml");
    for version in 0u16..=3 {
        let module = if version == 3 {
            "versioned_l3_bench".to_string()
        } else {
            format!("versioned_l3_v{version}_bench")
        };
        let mut cfg = ergo_sbe::GenerationConfig::new(&module);
        if version < 3 {
            cfg = cfg.with_encode_version(version);
        }
        write(&schema, cfg)?;
    }
    println!("cargo:rerun-if-changed=../tests/fixtures/schemas/versioned-l3-v3.xml");
    Ok(())
}

/// Extended parity schemas (test fixtures with sbe-tool reference crates).
fn generate_extended_parity(sbe_root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let oe_schema = sbe_root.join("tests/fixtures/schemas/optional_enum_nullify.xml");
    write(
        &oe_schema,
        ergo_sbe::GenerationConfig::new("parity_optional_enum_nullify_bench"),
    )?;
    let ext_schema = sbe_root.join("tests/fixtures/schemas/example-extension-schema.xml");
    write(
        &ext_schema,
        ergo_sbe::GenerationConfig::new("parity_extension_bench"),
    )?;
    let gwd_schema = sbe_root.join("tests/fixtures/schemas/group-with-data-schema.xml");
    write(
        &gwd_schema,
        ergo_sbe::GenerationConfig::new("parity_group_with_data_bench"),
    )?;
    println!("cargo:rerun-if-changed=../tests/fixtures/schemas/optional_enum_nullify.xml");
    println!("cargo:rerun-if-changed=../tests/fixtures/schemas/example-extension-schema.xml");
    println!("cargo:rerun-if-changed=../tests/fixtures/schemas/group-with-data-schema.xml");
    Ok(())
}

/// `NewOrder` twice: with source traits (`fixed()` + setters against
/// `encode_from`), and with `Side` / `Decimal9` mapped to application types
/// (mapped accessors against raw).
fn generate_new_order(manifest: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let schema = manifest.join("schemas/bench-new-order.xml");
    write(
        &schema,
        ergo_sbe::GenerationConfig::new("new_order_bench").with_source_traits(true),
    )?;
    write(
        &schema,
        ergo_sbe::GenerationConfig::new("new_order_mapped_bench")
            .with_enum_mapping(ergo_sbe::EnumMapping::new(
                "Side",
                "crate::new_order_fixture::AppSide",
            ))
            .with_composite_mapping(ergo_sbe::CompositeMapping::new(
                "Decimal9",
                "crate::new_order_fixture::AppPrice",
            )),
    )?;
    println!("cargo:rerun-if-changed=schemas/bench-new-order.xml");
    Ok(())
}

/// Fast-groups fixtures: a fixed-stride group with a composite (`L2Depth`), a
/// group whose entries hold var-data (`Trades`), and a fixed block plus one
/// var-data symbol (`BookTicker`, for the `decode_unchecked` assembly check).
fn generate_fast_groups(manifest: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for (file, module) in [
        ("l2-depth", "l2_depth_bench"),
        ("trades", "trades_bench"),
        ("book-ticker", "book_ticker_bench"),
        ("order-update", "order_update_bench"),
    ] {
        write(
            &manifest.join(format!("schemas/{file}.xml")),
            ergo_sbe::GenerationConfig::new(module),
        )?;
        println!("cargo:rerun-if-changed=schemas/{file}.xml");
    }
    Ok(())
}

/// Generate the codecs the Criterion benches compile against.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sbe_root = manifest
        .parent()
        .ok_or("benchmarks crate has no parent dir")?;

    let car_schema = sbe_root.join("tests/fixtures/schemas/example-schema.xml");
    // Benchmarks measure flyweights only — no domain objects.
    // Enable unchecked companions for single-binary checked vs unchecked comparison.
    write(&car_schema, ergo_sbe::GenerationConfig::new("car_bench"))?;

    let large_schema = manifest.join("schemas/large-composite.xml");
    write(
        &large_schema,
        ergo_sbe::GenerationConfig::new("large_comp_bench"),
    )?;

    let large_be_schema = manifest.join("schemas/large-composite-be.xml");
    write(
        &large_be_schema,
        ergo_sbe::GenerationConfig::new("large_comp_be_bench"),
    )?;

    let matrix_schema = manifest.join("schemas/codec-matrix.xml");
    write(
        &matrix_schema,
        ergo_sbe::GenerationConfig::new("codec_matrix_bench")
            .with_domain_objects(ergo_sbe::DomainVarData::Bytes),
    )?;

    let matrix_be_schema = manifest.join("schemas/codec-matrix-be.xml");
    write(
        &matrix_be_schema,
        ergo_sbe::GenerationConfig::new("codec_matrix_be_bench"),
    )?;

    let matrix_custom_header_schema = manifest.join("schemas/codec-matrix-custom-header.xml");
    write(
        &matrix_custom_header_schema,
        ergo_sbe::GenerationConfig::new("codec_matrix_custom_header_bench"),
    )?;

    generate_versioned_l3(sbe_root)?;

    println!("cargo:rerun-if-changed=../src/codegen");
    println!("cargo:rerun-if-changed=../src/codegen/mod.rs");
    println!("cargo:rerun-if-changed=../src/codegen/runtime.rs");
    println!("cargo:rerun-if-changed=../src/schema.rs");
    println!("cargo:rerun-if-changed=../src/ir.rs");
    println!("cargo:rerun-if-changed=../src/config.rs");
    println!("cargo:rerun-if-changed=schemas/large-composite.xml");
    println!("cargo:rerun-if-changed=schemas/large-composite-be.xml");
    println!("cargo:rerun-if-changed=schemas/codec-matrix.xml");
    println!("cargo:rerun-if-changed=schemas/codec-matrix-be.xml");
    let orderbook_schema = manifest.join("schemas/orderbook.xml");
    write(
        &orderbook_schema,
        ergo_sbe::GenerationConfig::new("orderbook_bench")
            .with_domain_objects(ergo_sbe::DomainVarData::Bytes),
    )?;

    let ob_decimal_schema = manifest.join("schemas/orderbook-decimal.xml");
    write(
        &ob_decimal_schema,
        ergo_sbe::GenerationConfig::new("orderbook_decimal_bench"),
    )?;

    let l2book_schema = manifest.join("schemas/l2-book.xml");
    write(
        &l2book_schema,
        ergo_sbe::GenerationConfig::new("l2book_bench").with_domain_type(
            ergo_sbe::ConversionSelector::named_type("Decimal"),
            "rust_decimal::Decimal",
        ),
    )?;

    println!("cargo:rerun-if-changed=schemas/codec-matrix-custom-header.xml");
    let null_option_schema = manifest.join("schemas/bench-null-option.xml");
    write(
        &null_option_schema,
        ergo_sbe::GenerationConfig::new("null_option_bench"),
    )?;

    let converters_schema = manifest.join("schemas/bench-converters.xml");
    write(
        &converters_schema,
        ergo_sbe::GenerationConfig::new("converters_bench").with_domain_type(
            ergo_sbe::ConversionSelector::named_type("Decimal"),
            "rust_decimal::Decimal",
        ),
    )?;

    generate_fast_groups(&manifest)?;

    generate_extended_parity(sbe_root)?;
    generate_new_order(&manifest)?;

    println!("cargo:rerun-if-changed=schemas/orderbook.xml");
    println!("cargo:rerun-if-changed=schemas/orderbook-decimal.xml");
    println!("cargo:rerun-if-changed=schemas/l2-book.xml");
    println!("cargo:rerun-if-changed=schemas/bench-null-option.xml");
    println!("cargo:rerun-if-changed=schemas/bench-converters.xml");
    Ok(())
}
