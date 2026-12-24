//! Shared test helpers for `ergon` integration tests.
//!
//! # Scratch crates share one target directory
//!
//! The `compile_and_run*` helpers build a throwaway crate per call. They all
//! build into one persistent target directory ([`scratch`]), so `ergo-sbe` and
//! its dependencies compile once, not once per call.
//!
//! # Never set `CARGO_NET_OFFLINE` on the scratch-crate builds
//!
//! The `compile_and_run*` helpers write a throwaway crate and `cargo build`
//! it. That crate resolves its own dependency graph (`jiff`, `rust_decimal`,
//! `proptest`, …), whose transitive closure is not a subset of this
//! workspace's, so a CI runner's cargo cache does not contain it. Forcing
//! offline fails on whichever transitive crate happens to be missing, while
//! passing on any developer machine with a warm `~/.cargo`. `coverage` under
//! `cargo llvm-cov` inherits `CARGO_NET_OFFLINE`, so always
//! `env_remove("CARGO_NET_OFFLINE")` on scratch cargo and never add
//! `--offline` to these helpers.

#![allow(missing_docs)]
#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod scratch;
pub use scratch::parallel_map;
use scratch::{Mode, ScratchCrate};

/// Source directory for one throwaway crate.
///
/// `std::env::temp_dir()` is shared OS-wide, not per-process, and every
/// `compile_and_run*` helper starts by `remove_dir_all`-ing its directory
/// before recreating it. Two `cargo test` invocations racing on the same
/// name (a local run overlapping CI, or `just test` and `just bench` both
/// exercising this suite) could delete the other process's in-flight
/// directory mid-build. The crate's name folds in this process's id and a
/// per-process counter ([`ScratchCrate::new`]), so the path is private to the
/// call that owns it, whatever name a test happens to reuse.
fn scratch_dir(krate: &ScratchCrate) -> PathBuf {
    std::env::temp_dir().join(krate.name())
}

use ergo_sbe::{
    DomainVarData, GenerateError, GenerationConfig, Generator, Schema, SchemaSource, parse,
};

pub struct Paths;

impl Paths {
    pub fn workspace_root() -> PathBuf {
        let cwd = std::env::current_dir().unwrap();
        for ancestor in cwd.ancestors() {
            if ancestor.join("Cargo.toml").exists() && (ancestor.join("sbe").exists()) {
                return ancestor.to_path_buf();
            }
        }
        let fallback = PathBuf::from("../..");
        if fallback.join("Cargo.toml").exists() {
            return fallback;
        }
        panic!("Cannot find workspace root from {cwd:?}");
    }

    pub fn sbe_dir() -> PathBuf {
        Self::workspace_root().join("sbe")
    }

    fn fixtures_dir() -> PathBuf {
        Self::sbe_dir()
            .join("tests")
            .join("fixtures")
            .join("schemas")
    }

    fn sbe_tool_test() -> PathBuf {
        Self::fixtures_dir()
    }

    pub fn example_schema() -> PathBuf {
        Self::fixtures_dir().join("example-schema.xml")
    }

    pub fn extension_schema() -> PathBuf {
        Self::fixtures_dir().join("extension-schema.xml")
    }

    pub fn bigendian_schema() -> PathBuf {
        Self::fixtures_dir().join("example-bigendian-test-schema.xml")
    }

    pub fn basic_variable_length_schema() -> PathBuf {
        Self::fixtures_dir().join("basic-variable-length-schema.xml")
    }

    pub fn fixed_array_schema() -> PathBuf {
        Self::fixtures_dir().join("fixed-sized-primitive-array-types.xml")
    }

    pub fn optional_enum_nullify_schema() -> PathBuf {
        Self::fixtures_dir().join("optional_enum_nullify.xml")
    }

    pub fn float_composite_schema() -> PathBuf {
        Self::fixtures_dir().join("float-composite-schema.xml")
    }

    pub fn all_types_le_schema() -> PathBuf {
        Self::fixtures_dir().join("all-types-le-schema.xml")
    }

    pub fn all_types_be_schema() -> PathBuf {
        Self::fixtures_dir().join("all-types-be-schema.xml")
    }

    pub fn zero_length_header_schema() -> PathBuf {
        Self::fixtures_dir().join("zero-length-header.xml")
    }

    pub fn custom_header_layout_schema() -> PathBuf {
        Self::fixtures_dir().join("custom-header-layout-schema.xml")
    }

    pub fn custom_header_layout_be_schema() -> PathBuf {
        Self::fixtures_dir().join("custom-header-layout-be-schema.xml")
    }

    pub fn uint64_vardata_be_schema() -> PathBuf {
        Self::fixtures_dir().join("uint64-vardata-be-schema.xml")
    }

    pub fn issue_schema(num: &str) -> PathBuf {
        Self::fixtures_dir().join(format!("issue{num}.xml"))
    }

    /// L3 orderbook: two sequential top-level groups (`bids` then `asks`), each
    /// with a nested `orders` group + `orderId` var-data. Canonical dual-group
    /// fixture for consuming-stage proofs.
    pub fn l3_orderbook_schema() -> PathBuf {
        Self::fixtures_dir().join("l3-orderbook-schema.xml")
    }

    pub fn versioned_l3_schema(version: u8) -> PathBuf {
        Self::fixtures_dir().join(format!("versioned-l3-v{version}.xml"))
    }

    /// Versioned groups and var-data used by the ordered one-pass decoder tests.
    pub fn ordered_decoder_version_tails_schema() -> PathBuf {
        Self::fixtures_dir().join("ordered-decoder-version-tails.xml")
    }

    pub fn bool_semantic_schema() -> PathBuf {
        Self::fixtures_dir().join("bool-semantic-schema.xml")
    }

    pub fn versioned_domain_schema() -> PathBuf {
        Self::fixtures_dir().join("versioned-domain-schema.xml")
    }

    /// A group with 2+ nested groups and 2+ var-data fields, exercising the
    /// ng_idx and nvd_idx counters in `generate_group_decoder`.
    pub fn multi_nested_group_schema() -> PathBuf {
        Self::fixtures_dir().join("multi-nested-group-schema.xml")
    }

    pub fn baseline_binary() -> PathBuf {
        Self::sbe_dir()
            .join("tests")
            .join("fixtures")
            .join("car_example_baseline_data.sbe")
    }

    pub fn extension_binary() -> PathBuf {
        Self::sbe_dir()
            .join("tests")
            .join("fixtures")
            .join("car_example_extension_data.sbe")
    }

    /// Generic path to a resource in `sbe-tool/src/test/resources/`.
    pub fn sbe_tool_test_resource(name: &str) -> PathBuf {
        Self::sbe_tool_test().join(name)
    }

    /// Checked-in sbe-tool Rust reference crate for dual-encode wire parity.
    /// Layout: `sbe/tests/sbe_tool_reference/<key>/` (Cargo package `parity_<key>`).
    pub fn sbe_tool_reference(key: &str) -> PathBuf {
        Self::sbe_dir()
            .join("tests")
            .join("sbe_tool_reference")
            .join(key)
    }
}

pub fn generate(xml_path: &Path, module_name: &str) -> (Schema, String) {
    let ir =
        parse(SchemaSource::file(xml_path)).unwrap_or_else(|e| panic!("parse {xml_path:?}: {e}"));
    let schema = Schema::from_ir(ir);
    let mut g = Generator::new(GenerationConfig::new(module_name));
    let (modules, _warnings) = g.generate(&schema).unwrap().into_parts();
    let module = modules.into_iter().next().unwrap();
    (schema, module.source)
}

/// The first module's source, generated from inline schema XML.
///
/// # Panics
/// When the XML does not parse: a bug in the test, not what it checks.
pub fn generate_inline(xml: &str, config: GenerationConfig) -> Result<String, GenerateError> {
    let schema = Schema::from_ir(parse(SchemaSource::xml(xml)).expect("schema parses"));
    let set = Generator::new(config).generate(&schema)?;
    Ok(set.modules().next().expect("one module").source.clone())
}

/// The `L2Depth` benchmark schema's source.
pub fn l2_source(module: &str) -> String {
    generate(
        &Paths::sbe_dir().join("benchmarks/schemas/l2-depth.xml"),
        module,
    )
    .1
}

/// Verify generated source parses as valid Rust syntax and contains expected items.
pub fn assert_source_ok(src: &str, expected: &[&str]) {
    syn::parse_file(src).expect("generated code is not valid Rust");
    for item in expected {
        assert!(src.contains(item), "missing expected item: {item}");
    }
}

/// Whether any `impl` block whose `Self` type's last path segment is
/// `type_name` (e.g. `"CarEncoder"`, ignoring generics) defines a method
/// named `method`.
///
/// A plain `src.contains(method)` check cannot tell a method on the type
/// under test from a same-named method the generator emits on an unrelated
/// type; the ordered decode lane's `fixed` callback and the encoder's
/// fixed phase share a name but are different invariants.
/// Parsing scopes the check to the type that actually owns the invariant.
pub fn impl_for_type_defines_method(src: &str, type_name: &str, method: &str) -> bool {
    let file = syn::parse_file(src).expect("generated code is not valid Rust");
    file.items.iter().any(|item| {
        let syn::Item::Impl(imp) = item else {
            return false;
        };
        let syn::Type::Path(ty) = imp.self_ty.as_ref() else {
            return false;
        };
        let Some(seg) = ty.path.segments.last() else {
            return false;
        };
        if seg.ident != type_name {
            return false;
        }
        imp.items.iter().any(|item| match item {
            syn::ImplItem::Fn(f) => f.sig.ident == method,
            _ => false,
        })
    })
}

/// Write generated source + a `main()` test body into a temp crate, compile,
/// and run.  `code` is placed directly inside `main()`.
pub fn compile_and_run(module_name: &str, source: &str, code: &str) {
    let _ = _compile_and_run(module_name, source, code, &[], "");
}

/// Like [`compile_and_run`], but returns combined stdout (for keep-gate samples).
pub fn compile_and_run_capture(module_name: &str, source: &str, code: &str) -> String {
    _compile_and_run(module_name, source, code, &[], "")
}

/// Like [`compile_and_run`] but appends `deps` to `[dependencies]` in the
/// temp crate's `Cargo.toml` (e.g. `"jiff = \"1\"\n"`).
pub fn compile_and_run_with_deps(module_name: &str, source: &str, code: &str, deps: &str) {
    let _ = _compile_and_run(module_name, source, code, &[], deps);
}

/// Diagnostic-checked negative proof: write generated source + a `main()` body
/// into a temp crate and require both a compile failure and every supplied
/// diagnostic fragment. This prevents an unrelated syntax/import error from
/// making a UI contract test pass accidentally.
pub fn compile_fails_with_diagnostics(
    module_name: &str,
    source: &str,
    code: &str,
    expected_diagnostics: &[&str],
) {
    compile_fails_with_diagnostics_excluding(module_name, source, code, expected_diagnostics, &[]);
}

/// [`compile_fails_with_diagnostics`], and none of `absent` may appear in the
/// compiler's output: a fixture that must fail for one reason only (say, only
/// the field setters are candidates, never a third item).
pub fn compile_fails_with_diagnostics_excluding(
    module_name: &str,
    source: &str,
    code: &str,
    expected_diagnostics: &[&str],
    absent: &[&str],
) {
    assert!(
        !expected_diagnostics.is_empty(),
        "compile-fail test {module_name} must name its intended diagnostic"
    );
    // `true`: clear ambient RUSTFLAGS (see below).
    let krate = ScratchCrate::new(&format!("{module_name}_cf"), true);
    let dir = scratch_dir(&krate);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src");
    fs::create_dir_all(&src).unwrap();

    fs::write(src.join(format!("{module_name}.rs")), source).unwrap();

    let main = format!(
        "#![allow(dead_code,unused_imports,unused_variables)]\n\
         mod {module_name};\nuse {module_name}::*;\nfn main() {{\n{code}\n}}\n"
    );
    fs::write(src.join("main.rs"), &main).unwrap();

    let sbe_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("sbe");
    let cargo = format!(
        "[package]\nname=\"{}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\
         [dependencies]\n\
         ergo-sbe = {{ path = \"{}\", features = [\"compact_str\", \"smol_str\", \"bytes\", \"jiff\"] }}\n",
        krate.name(),
        sbe_path.display(),
    );
    fs::write(dir.join("Cargo.toml"), &cargo).unwrap();
    krate.write_lockfile(&dir);

    // The crate's name is unique to this call, so the build below always
    // compiles this fixture: a cached success can never stand in for it.
    let out = krate
        .exec(&dir, Mode::Build)
        // A compile-fail fixture asserts that a lint or type error FIRES. Ambient
        // RUSTFLAGS can silence exactly that: `cargo mutants` runs with
        // `cap_lints = true` (.cargo/mutants.toml), which caps every lint to
        // `allow`, so a `#[deny(unused_must_use)]` fixture compiled cleanly and
        // the test reported "expected a compile error, but the crate built
        // successfully". `krate` clears both spellings so the fixture's own
        // attributes decide the outcome, not the environment that invoked the
        // suite (the recorded rustc command of `exec` was recorded under the
        // same cleared environment).
        .expect("cargo build failed");

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&dir);

    if out.status.success() {
        panic!(
            "compile_fails_with_diagnostics {module_name}: expected a compile error, but the crate built successfully.\nstderr:\n{stderr}"
        );
    }
    for expected in expected_diagnostics {
        assert!(
            stderr.contains(expected),
            "compile-fail {module_name} failed for the wrong reason: missing diagnostic fragment {expected:?}\nstderr:\n{stderr}"
        );
    }
    for unwanted in absent {
        assert!(
            !stderr.contains(unwanted),
            "compile-fail {module_name} failed for another reason too: diagnostic fragment {unwanted:?}\nstderr:\n{stderr}"
        );
    }
}

/// Build `modules` into a library crate and run `cargo test --doc` on it.
///
/// `root_items` is appended to `lib.rs` (e.g. trait impls a module needs).
/// Returns the combined output on failure, so a caller can assert either way.
pub fn run_doctests(
    crate_name: &str,
    modules: &[(&str, &str)],
    root_items: &str,
    deps: &str,
) -> Result<(), String> {
    let krate = ScratchCrate::new(&format!("{crate_name}_doctest"), false);
    let dir = scratch_dir(&krate);
    let _ = fs::remove_dir_all(&dir);
    let src = dir.join("src");
    fs::create_dir_all(&src).map_err(|e| e.to_string())?;
    let mut lib = String::from("#![allow(dead_code, unused_imports, unused_variables)]\n");
    for (name, source) in modules {
        fs::write(src.join(format!("{name}.rs")), source).map_err(|e| e.to_string())?;
        lib.push_str(&format!("pub mod {name};\n"));
    }
    lib.push_str(root_items);
    fs::write(src.join("lib.rs"), lib).map_err(|e| e.to_string())?;
    let sbe_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cargo = format!(
        "[package]\nname=\"{}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\
         [dependencies]\n\
         ergo-sbe = {{ path = \"{}\", features = [\"compact_str\", \"smol_str\", \"bytes\", \"jiff\"] }}\n{deps}",
        krate.name(),
        sbe_path.display(),
    );
    fs::write(dir.join("Cargo.toml"), cargo).map_err(|e| e.to_string())?;
    krate.write_lockfile(&dir);
    let out = krate
        .cargo()
        .args(["test", "--doc"])
        .current_dir(&dir)
        .output()
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Like `compile_and_run` but adds the given feature to `[features]` in the
/// temp crate's `Cargo.toml` and passes `--features <feature>` at build time.
pub fn compile_and_run_with_feature(module_name: &str, source: &str, code: &str, feature: &str) {
    let _ = _compile_and_run(module_name, source, code, &[feature], "");
}

fn _compile_and_run(
    module_name: &str,
    source: &str,
    code: &str,
    features: &[&str],
    deps: &str,
) -> String {
    let krate = ScratchCrate::new(&format!("{module_name}_test"), false);
    let dir = scratch_dir(&krate);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src");
    fs::create_dir_all(&src).unwrap();

    fs::write(src.join(format!("{module_name}.rs")), source).unwrap();

    let main = format!(
        "#![allow(dead_code,unused_imports,unused_variables)]\n\
         mod {module_name};\nuse {module_name}::*;\n\
         fn main() -> Result<(), Box<dyn std::error::Error>> {{\n{code}\nOk(())\n}}\n"
    );
    fs::write(src.join("main.rs"), &main).unwrap();

    let sbe_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("sbe");
    let mut cargo = format!(
        "[package]\nname=\"{}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\
         [dependencies]\n",
        krate.name(),
    );
    // Only add ergo-sbe if the caller hasn't already provided a custom dep string.
    if !deps.contains("ergo-sbe") {
        cargo.push_str(&format!(
            "ergo-sbe = {{ path = \"{}\", features = [\"compact_str\", \"smol_str\", \"bytes\", \"jiff\"] }}\n",
            sbe_path.display(),
        ));
    }
    if !features.is_empty() {
        cargo.push_str("[features]\n");
        for f in features {
            cargo.push_str(&format!("{f} = []\n"));
        }
    }
    if !deps.is_empty() {
        cargo.push_str(deps);
    }
    fs::write(dir.join("Cargo.toml"), &cargo).unwrap();
    krate.write_lockfile(&dir);

    let out = krate
        .exec(&dir, Mode::Run(features))
        .expect("cargo run failed");

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let _ = fs::remove_dir_all(&dir);

    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        panic!("test {module_name} FAILED\nstdout:\n{stdout}\nstderr:\n{e}");
    }
    stdout
}

/// Generate, compile, and run a test against a binary fixture.
/// `code` is placed in `main()` and can refer to the fixture bytes via `FIXTURE`.
pub fn run_fixture_test(name: &str, schema: &Path, fixture: &Path, code: &str) {
    let bytes = fs::read(fixture).unwrap_or_else(|e| panic!("fixture {fixture:?}: {e}"));
    let hex = bytes
        .iter()
        .map(|b| format!("0x{b:02x}u8"))
        .collect::<Vec<_>>()
        .join(", ");
    let (_, src) = generate(schema, name);
    let body = format!("let FIXTE: &[u8] = &[{hex}];\n{code}");
    compile_and_run(name, &src, &body);
}

/// Dual-encode wire parity: generate ergo-sbe for `schema`, path-depend on the
/// checked-in sbe-tool reference crate `tool_key`, then compile+run `code`.
///
/// Inside `code`:
/// - `use ergo::*;` is already applied
/// - sbe-tool crate is available as `tool::...` (`package = "parity_<tool_key>"`)
/// - helper `assert_frames_eq(label, ergo, tool)` is in scope
///
/// The test body should encode the same logical payload with both generators
/// and call `assert_frames_eq`.
///
/// `ergo` is generated with `with_validate(true)`, and `assert_frames_eq`
/// also requires `AnyMessage::validate()` to accept every sbe-tool frame, so
/// the whole parity corpus guards `validate()` against false rejects.
pub fn dual_encode_run(test_name: &str, schema: &Path, tool_key: &str, code: &str) {
    let ir = parse(SchemaSource::file(schema)).unwrap_or_else(|e| panic!("parse {schema:?}: {e}"));
    let generated = Generator::new(GenerationConfig::new("ergo").with_validate(true))
        .generate(&Schema::from_ir(ir))
        .unwrap_or_else(|e| panic!("generate {schema:?}: {e}"));
    let ergo_src = generated
        .modules()
        .next()
        .map(|m| m.source.clone())
        .expect("one module");
    let validate = r#"
    match ergo::AnyMessage::decode(frame, 0) {
        Ok(message) => {
            if let Err(e) = message.validate() {
                panic!("{label}: validate() rejected an sbe-tool frame: {e}");
            }
        }
        Err(e) => panic!("{label}: AnyMessage::decode failed before validate(): {e}"),
    }
"#;
    dual_encode_run_inner(test_name, &[("ergo", &ergo_src)], tool_key, code, validate);
}

/// Like [`dual_encode_run`] but with several ergo-sbe modules in one crate,
/// such as the same schema generated at different `with_encode_version` settings,
/// so one sbe-tool oracle can be given wire from every acting version.
///
/// The first module is also glob-imported (`use <first>::*;`) so single-module
/// bodies read the same as [`dual_encode_run`].
pub fn dual_encode_run_modules(
    test_name: &str,
    modules: &[(&str, &str)],
    tool_key: &str,
    code: &str,
) {
    dual_encode_run_inner(test_name, modules, tool_key, code, "");
}

/// `validate_frame` is the body of `fn validate_frame(label, frame)`, which
/// `assert_frames_eq` calls on the sbe-tool frame once the bytes match.
fn dual_encode_run_inner(
    test_name: &str,
    modules: &[(&str, &str)],
    tool_key: &str,
    code: &str,
    validate_frame: &str,
) {
    assert!(
        !modules.is_empty(),
        "dual_encode_run_modules({test_name}) requires at least one module"
    );
    let tool_path = Paths::sbe_tool_reference(tool_key);
    assert!(
        tool_path.join("Cargo.toml").is_file(),
        "missing sbe-tool reference crate at {tool_path:?}; regenerate with scripts/regenerate-sbe-tool-reference.sh"
    );
    let tool_path_str = tool_path
        .canonicalize()
        .unwrap_or_else(|e| panic!("canonicalize {tool_path:?}: {e}"))
        .display()
        .to_string();
    // Escape backslashes for Windows paths in TOML strings.
    let tool_path_toml = tool_path_str.replace('\\', "/");
    let package = format!("parity_{tool_key}");

    let krate = ScratchCrate::new(&format!("{test_name}_dual"), false);
    let dir = scratch_dir(&krate);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src");
    fs::create_dir_all(&src).unwrap();

    let mut mod_decls = String::new();
    for (name, source) in modules {
        fs::write(src.join(format!("{name}.rs")), source).unwrap();
        mod_decls.push_str(&format!("mod {name};\n"));
    }
    mod_decls.push_str(&format!("use {}::*;\n", modules[0].0));

    let main = format!(
        r#"#![allow(dead_code, unused_imports, unused_variables, unused_mut, unused_assignments, clippy::all)]
{mod_decls}

fn assert_frames_eq(label: &str, ergo: &[u8], tool: &[u8]) {{
    assert_eq!(ergo.len(), tool.len(), "{{label}}: encoded length mismatch — ergon={{}}, sbe_tool={{}}", ergo.len(), tool.len());
    if ergo != tool {{
        let n = ergo.len().min(tool.len());
        let mut first = None;
        for i in 0..n {{
            if ergo[i] != tool[i] {{
                first = Some(i);
                break;
            }}
        }}
        panic!(
            "{{}}: frames differ ergo_len={{}} tool_len={{}} first_mismatch={{:?}}\\n  ergo[:64]={{:02x?}}\\n  tool[:64]={{:02x?}}",
            label,
            ergo.len(),
            tool.len(),
            first,
            &ergo[..ergo.len().min(64)],
            &tool[..tool.len().min(64)],
        );
    }}
    validate_frame(label, tool);
}}

fn validate_frame(label: &str, frame: &[u8]) {{
{validate_frame}
}}

fn main() -> Result<(), Box<dyn std::error::Error>> {{
{code}
Ok(())
}}
"#
    );
    fs::write(src.join("main.rs"), &main).unwrap();

    // The generated ergo module references `ergo_sbe::…` for the optional
    // string/byte types, so the dependency must be present regardless of which
    // features the outer test run enables.
    let sbe_path_toml = Paths::sbe_dir().display().to_string().replace('\\', "\\\\");
    let cargo = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
tool = {{ path = "{tool_path_toml}", package = "{package}" }}
ergo-sbe = {{ path = "{sbe_path_toml}", features = ["compact_str", "smol_str", "bytes", "jiff"] }}
"#,
        name = krate.name(),
    );
    fs::write(dir.join("Cargo.toml"), &cargo).unwrap();
    krate.write_lockfile(&dir);

    let out = krate
        .exec(&dir, Mode::Run(&[]))
        .expect("cargo run failed to start");

    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let o = String::from_utf8_lossy(&out.stdout);
        // Keep the temp dir on failure for debugging.
        panic!(
            "dual_encode {test_name} FAILED (dir={})\nstdout:\n{o}\nstderr:\n{e}",
            dir.display()
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// Cross-check the generated message-header decoder against the matching
/// sbe-tool codec and independently constructed wire bytes.
///
/// This deliberately exercises decoding separately from full-frame encoder
/// parity: an encoder and decoder can disagree while self-roundtrip tests still
/// pass. `big_endian` is supplied by the test matrix rather than read from
/// ergo-sbe's IR, so a byte-order regression cannot bless itself.
pub fn dual_header_decode_run(test_name: &str, schema: &Path, tool_key: &str, big_endian: bool) {
    let (ergo_header, tool_header, header_len, extra_checks) = if tool_key == "custom_header" {
        (
            "CustomMessageHeader",
            "custom_message_header_codec::CustomMessageHeaderDecoder",
            "12",
            r#"
            assert_eq!(ergo_header.extra(), 0, "ergo extra");
            assert_eq!(tool_header.extra(), 0, "tool extra");
            "#,
        )
    } else {
        (
            "MessageHeader",
            "message_header_codec::MessageHeaderDecoder",
            "MESSAGE_HEADER_ENCODED_LENGTH",
            r#"
            assert_eq!(
                MessageHeader::peek_header(&wire),
                Some(PeekedHeader { template_id, schema_id }),
                "ergo header peek",
            );
            "#,
        )
    };
    let code = format!(
        r###"
        use tool::{tool_header} as ToolHeaderDecoder;

        let cases = [
            (0u16, 1u16, 2u16, 3u16),
            (0x1234u16, 0x5678u16, 0x2345u16, 0x6789u16),
            (u16::MAX - 1, u16::MAX - 2, u16::MAX - 3, u16::MAX - 4),
        ];

        for (block_length, template_id, schema_id, version) in cases {{
            let to_wire = |value: u16| -> [u8; 2] {{
                if {big_endian} {{
                    value.to_be_bytes()
                }} else {{
                    value.to_le_bytes()
                }}
            }};

            let mut wire = [0u8; {header_len}];
            wire[0..2].copy_from_slice(&to_wire(block_length));
            wire[2..4].copy_from_slice(&to_wire(template_id));
            wire[4..6].copy_from_slice(&to_wire(schema_id));
            wire[6..8].copy_from_slice(&to_wire(version));

            let ergo_header = {ergo_header}(wire);
            assert_eq!(ergo_header.block_length(), block_length, "ergo blockLength");
            assert_eq!(ergo_header.template_id(), template_id, "ergo templateId");
            assert_eq!(ergo_header.schema_id(), schema_id, "ergo schemaId");
            assert_eq!(ergo_header.version(), version, "ergo version");

            let tool_header =
                ToolHeaderDecoder::default().wrap(tool::ReadBuf::new(&wire), 0);
            assert_eq!(tool_header.block_length(), block_length, "tool blockLength");
            assert_eq!(tool_header.template_id(), template_id, "tool templateId");
            assert_eq!(tool_header.schema_id(), schema_id, "tool schemaId");
            assert_eq!(tool_header.version(), version, "tool version");
            {extra_checks}
        }}
        "###,
    );
    dual_encode_run(test_name, schema, tool_key, &code);
}

/// Generate two modules, write them into the same temp crate, compile, and run.
/// `module_a` / `source_a` and `module_b` / `source_b` are written as separate
/// Rust source files; `code` goes inside `main()` and can `use` both modules.
pub fn compile_and_run_two_modules(
    test_name: &str,
    module_a: &str,
    source_a: &str,
    module_b: &str,
    source_b: &str,
    code: &str,
) {
    compile_and_run_modules(
        test_name,
        &[(module_a, source_a), (module_b, source_b)],
        code,
    );
}

/// Generate `modules` (name, source) into one temp crate, compile, and run.
/// `code` goes inside `main()` and can `use` every named module.
pub fn compile_and_run_modules(test_name: &str, modules: &[(&str, &str)], code: &str) {
    compile_and_run_modules_with_deps(test_name, modules, code, "");
}

/// [`compile_and_run_modules`] with `deps` appended to `[dependencies]`.
pub fn compile_and_run_modules_with_deps(
    test_name: &str,
    modules: &[(&str, &str)],
    code: &str,
    deps: &str,
) {
    assert!(
        !modules.is_empty(),
        "compile_and_run_modules({test_name}) requires at least one module"
    );
    let krate = ScratchCrate::new(&format!("{test_name}_test"), false);
    let dir = scratch_dir(&krate);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src");
    fs::create_dir_all(&src).unwrap();

    let mut mod_decls = String::new();
    for (name, source) in modules {
        fs::write(src.join(format!("{name}.rs")), source).unwrap();
        mod_decls.push_str(&format!("mod {name};\n"));
    }

    let main = format!(
        "#![allow(dead_code,unused_imports,unused_variables)]\n\
         {mod_decls}\
         fn main() -> Result<(), Box<dyn std::error::Error>> {{\n{code}\nOk(())\n}}\n"
    );
    fs::write(src.join("main.rs"), &main).unwrap();

    let sbe_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("sbe");
    let cargo = format!(
        "[package]\nname=\"{}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\
         [dependencies]\n\
         ergo-sbe = {{ path = \"{}\", features = [\"compact_str\", \"smol_str\", \"bytes\", \"jiff\"] }}\n{deps}",
        krate.name(),
        sbe_path.display(),
    );
    fs::write(dir.join("Cargo.toml"), &cargo).unwrap();
    krate.write_lockfile(&dir);

    let out = krate.exec(&dir, Mode::Run(&[])).expect("cargo run failed");

    let _ = fs::remove_dir_all(&dir);

    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let o = String::from_utf8_lossy(&out.stdout);
        panic!("test {test_name} FAILED\nstdout:\n{o}\nstderr:\n{e}");
    }
}

pub fn generate_domain(xml_path: &Path, module_name: &str) -> (Schema, String) {
    generate_domain_with(xml_path, module_name, |c| {
        c.with_domain_objects(DomainVarData::Bytes)
    })
}

pub fn generate_domain_with(
    xml_path: &Path,
    module_name: &str,
    configure: impl FnOnce(GenerationConfig) -> GenerationConfig,
) -> (Schema, String) {
    let ir =
        parse(SchemaSource::file(xml_path)).unwrap_or_else(|e| panic!("parse {xml_path:?}: {e}"));
    let schema = Schema::from_ir(ir);
    let config = configure(GenerationConfig::new(module_name));
    let mut g = Generator::new(config);
    let ms = g.generate(&schema).unwrap();
    let module = ms.modules().next().unwrap();
    (schema, module.source.clone())
}

pub mod encoded_length_matrix;
