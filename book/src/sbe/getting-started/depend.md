# Depend on the generator

The minimal path is codegen only. Generated codecs embed their own
`sbe_rt` and do not link `ergo-sbe` into the application. Schema parse
errors render a source snippet when `main` in `build.rs` returns
`ergo_sbe::miette::Result<()>`; with `Box<dyn std::error::Error>` they print a
raw `Debug` dump:

```toml
[build-dependencies]
ergo-sbe = "0.1"
# no [dependencies] ergo-sbe
```

For convenience, also add `ergo-sbe` as a normal dependency when you use
`sbe_mod!` (the macro expands in the app crate):

```toml
[build-dependencies]
ergo-sbe = "0.1"

[dependencies]
ergo-sbe = "0.1"   # only needed for sbe_mod!
```

See [Samples](../../samples/overview.md) for monorepo crates that use each pattern.
