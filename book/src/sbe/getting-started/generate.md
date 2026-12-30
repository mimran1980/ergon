# Generate in build.rs

One call parses the schema and generates the codec:
[`generate`](https://docs.rs/ergo-sbe/latest/ergo_sbe/fn.generate.html)`(source, config)`.
Then choose where `build.rs` writes the Rust files. `$OUT_DIR` is Cargo's
private build output directory. `dir` is a directory you supply.

| Write with | Output | Use when |
|---|---|---|
| `.write_to_out_dir()` | Cargo's `$OUT_DIR`, included as in [Include generated code](include.md) | Products: nothing generated lands in the source tree |
| `.write_to(dir)` | A directory you choose, such as a gitignored `src/generated/` | You want go-to-definition into the generated code |

Both publish every module or none, print `cargo::rerun-if-changed` for the
schema file and every resolved include, and print
[build warnings](error-diagnostics.md#build-warnings) as `cargo::warning`.

Choose the `source` argument by where the XML lives. An `xi:include` pulls in
another schema file. Cargo uses `rerun-if-changed` to watch a file for edits.

| Input to `generate` | File lookup and rebuild behaviour |
|---|---|
| `SchemaSource::file(path)` (or a `&Path` or `PathBuf`) | Reads the file. An `xi:include` is looked for in the folder of the file that names it, and nowhere else |
| `SchemaSource::xml(text)` | Inline XML, for example from `include_str!`. Only its includes are watched, so add your own `rerun-if-changed` for the XML. It has no folder, so an `xi:include` in it needs an absolute path |

A bare `&str` does not compile as a source: say whether it is a path or XML.

Return `ergo_sbe::miette::Result<()>` from `main`, as in
[Getting started](../getting-started.md#3-generate-the-codec), and a schema
error prints the line that is wrong. With `Box<dyn std::error::Error>` it
prints a raw `Debug` dump.

The feature-tour sample writes to `src/generated/` and maps some wire types to
Rust ones ([Configuration](../configuration.md)):

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/build.rs:build_rs_example}}
```

`generate` is
[`parse`](https://docs.rs/ergo-sbe/latest/ergo_sbe/fn.parse.html), then
`Schema::from_ir`, then
[`Generator::generate`](https://docs.rs/ergo-sbe/latest/ergo_sbe/struct.Generator.html).
Call those directly to inspect the intermediate representation (IR) of the
parsed schema or to generate several schemas
that share types ([Multi-schema patterns](multi-schema.md)).
