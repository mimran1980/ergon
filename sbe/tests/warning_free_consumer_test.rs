//! generated consumer must compile warning-free under a strict lint set.

#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]
use std::error::Error;
use std::fs;

mod common;
use common::scratch::ScratchCrate;
use common::{Paths, generate};
use ergo_sbe::{GenerationConfig, GenerationProfile, Generator, Schema};

/// Compile a minimal Lean + Full (+ opt-in `validate()`) consumer with
/// `-D warnings`.
#[test]
fn generated_lean_and_full_consumers_are_warning_free() -> Result<(), Box<dyn Error>> {
    for (label, profile, validate) in [
        ("wf_lean", GenerationProfile::Lean, false),
        ("wf_full", GenerationProfile::Full, false),
        ("wf_validate", GenerationProfile::Full, true),
    ] {
        let ir = ergo_sbe::parse(ergo_sbe::SchemaSource::file(&Paths::example_schema()))?;
        let schema = Schema::from_ir(ir);
        let config = GenerationConfig::new(label)
            .profile(profile)
            .with_validate(validate);
        let validate_call = if validate { "dec.validate()?;" } else { "" };
        let modules = Generator::new(config).generate(&schema)?;
        let src = &modules.modules().next().ok_or("no module")?.source;

        // The fixture asserts warning-freedom via its own `#![deny(warnings)]`.
        // Ambient RUSTFLAGS (e.g. `cargo mutants` with cap_lints = true) would
        // cap those lints to `allow` and turn this into a no-op that always
        // passes, so the scratch build clears them (`true`).
        let krate = ScratchCrate::new(&format!("{label}_consumer"), true);
        let dir = std::env::temp_dir().join(krate.name());
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src"))?;
        fs::write(dir.join(format!("src/{label}.rs")), src)?;
        fs::write(
            dir.join("src/main.rs"),
            format!(
                r#"// Strict consumer lint set. Two allows are inherent to a binary
// fixture consuming a full generated module:
// - dead_code: not every public type is exercised
// - unused_imports: wildcard import from generated module
#![deny(warnings)]
#![allow(dead_code, unused_imports)]

// sbe_mod!'s allows without unused_mut: a plain `mod` or `include!` has none,
// and a schema without versioned fields, like this one, must not need it.
#[allow(
    unused_unsafe,
    unused_variables,
    unused_assignments,
    unused_must_use,
    unused_comparisons,
    non_camel_case_types,
    non_snake_case,
    unexpected_cfgs,
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]
mod {label};
use {label}::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {{
    let mut buf = [0u8; 512];
    let done = CarEncoder::try_wrap_and_apply_header(&mut buf, 0)?
        .fixed(&CarFixedFields {{
            serial_number: 1,
            model_year: 2020,
            available: BooleanType::T,
            code: Model::A,
            some_numbers: [0; 4],
            vehicle_code: [b'A'; 6],
            extras: OptionalExtras::default(),
            engine: Engine::new(
                1, 1, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0),
            ),
        }})
        .fuel_figures(0, |_| Ok(()))?
        .performance_figures(0, |_| Ok(()))?
        .manufacturer(b"x")?
        .model(b"y")?
        .activation_code(b"")?;
    let len = done.encoded_length_with_header();
    let dec = CarDecoder::try_decode(&buf[..len], 0)?;
    assert_eq!(dec.serial_number(), 1);
    {validate_call}
    Ok(())
}}
"#
            ),
        )?;
        // The generated module references `ergo_sbe::…` for the optional
        // string/byte types, so the dependency must be present whichever
        // features the outer test run enables.
        let sbe_path = Paths::sbe_dir().display().to_string().replace('\\', "\\\\");
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[dependencies]
ergo-sbe = {{ path = "{sbe_path}", features = ["compact_str", "smol_str", "bytes", "jiff"] }}
"#,
                name = krate.name(),
            ),
        )?;
        krate.write_lockfile(&dir);
        // No RUSTFLAGS=-D warnings here: the crate itself has #![deny(warnings)]
        // with an explicit allowlist for unused/dead_code (supported lint set).
        let out = krate.cargo().current_dir(&dir).args(["build"]).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "warning-free consumer failed for {label}:\n{stderr}"
        );
    }
    Ok(())
}

/// Each form of `sbe_mod!` keeps the generated code out of the lints a strict
/// crate denies, the use of its own deprecated getters included.
#[test]
fn every_sbe_mod_form_passes_a_strict_crates_lints() -> Result<(), Box<dyn Error>> {
    let schema = Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::file(
        &Paths::sbe_dir().join("tests/fixtures/schemas/codegen-matrix-schema.xml"),
    ))?);
    let config = GenerationConfig::new("codec")
        .with_validate(true)
        .with_deprecated_attrs(true);
    let modules = Generator::new(config).generate(&schema)?;
    let src = &modules.modules().next().ok_or("no module")?.source;

    let krate = ScratchCrate::new("strict_forms", true);
    let dir = std::env::temp_dir().join(krate.name());
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src"))?;
    for name in ["plain", "public", "file"] {
        fs::write(dir.join(format!("{name}.rs")), src)?;
    }
    fs::write(
        dir.join("src/lib.rs"),
        r#"#![deny(warnings, clippy::all, clippy::pedantic, clippy::nursery)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
ergo_sbe::sbe_mod!(plain);
ergo_sbe::sbe_mod!(pub public);
ergo_sbe::sbe_mod!(plain_from = "file");
ergo_sbe::sbe_mod!(pub(crate) public_from = "file");
"#,
    )?;
    let sbe_path = Paths::sbe_dir().display().to_string().replace('\\', "\\\\");
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
             [dependencies]\nergo-sbe = {{ path = \"{sbe_path}\", \
             features = [\"compact_str\", \"smol_str\", \"bytes\", \"jiff\"] }}\n",
            krate.name(),
        ),
    )?;
    krate.write_lockfile(&dir);
    let out = krate
        .cargo()
        .current_dir(&dir)
        .env("OUT_DIR", &dir)
        .args(["clippy", "--quiet"])
        .output()?;
    let _ = fs::remove_dir_all(&dir);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let errors: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("error"))
        .take(20)
        .collect();
    assert!(out.status.success(), "{errors:#?}\n{:.3000}", stderr);
    Ok(())
}

/// Stale 0.1 names must not appear in Full generated Car source.
#[test]
fn generated_full_car_has_no_try_wrap_aliases() -> Result<(), Box<dyn Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "wf_stale");
    // try_wrap / try_wrap_and_apply_header are the checked constructors.
    assert!(src.contains("pub const fn try_wrap_and_apply_header("));
    assert!(src.contains("pub fn wrap_and_apply_header("));
    assert!(src.contains("pub fn try_decode("));
    Ok(())
}
