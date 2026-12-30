# Build patterns

`build-dependencies` supplies `build.rs`. `dependencies` supplies the crate itself.
`none` omits `ergo-sbe` there. Start with Cargo's output directory (`OUT_DIR`).

| Pattern | `build-dependencies` | `dependencies` | Typical use |
|---------|----------------------|----------------|-------------|
| `OUT_DIR` | `ergo-sbe` | none | Products: `generate(..)?.write_to_out_dir()`, then `include!(concat!(env!("OUT_DIR"), …))` ([Getting started](../sbe/getting-started.md)) |
| `src/generated/` | `ergo-sbe` | none | Samples with a generation step in `build.rs`: `generate(..)?.write_to("src/generated")`, then `#[path = "generated/….rs"]`. Your editor can open the file |
| `OUT_DIR` with the macro | `ergo-sbe` | `ergo-sbe` | `ergo-aeron-cluster`: as the first row, with `sbe_mod!` for the `include!` |
| Runtime only | none | `ergo-sbe` | Call `generate`, or `parse` + `Generator`, as a library (no `build.rs`) |

### Seeing generated code (without committing it)

`include!(concat!(env!("OUT_DIR"), …))` and `sbe_mod!` put files under a
hashed path like `target/debug/build/<crate>-<hash>/out/….rs`, which is
awkward to open by hand.

Samples instead write to a stable, local path:

```text
samples/<name>/src/generated/*.rs   # created on cargo build, gitignored
```

1. `cargo build --manifest-path samples/sbe-feature-tour/Cargo.toml`
2. Open `samples/sbe-feature-tour/src/generated/feature_tour.rs`
3. From app code, Go to definition on `CarEncoder` / etc. should land there

Root `.gitignore` has `**/src/generated/`. Do not commit those trees
(a large exchange schema generates several MB). Rebuild after a clean clone.

```rust,ignore
  // build.rs
  let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/generated");
  ergo_sbe::generate(ergo_sbe::SchemaSource::file("schemas/messages.xml"), config)?
    .write_to(&out)?;

  // src/lib.rs: real path, so IDE go-to-definition works
  #[allow(dead_code, unused_imports, non_camel_case_types, non_snake_case, clippy::all, warnings)]
  #[path = "generated/messages.rs"]
  mod messages;
```
