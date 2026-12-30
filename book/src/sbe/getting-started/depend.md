# Depend on the generator

Generated codecs carry their own runtime module, `sbe_rt`, so a build
dependency is enough:

```toml
[build-dependencies]
ergo-sbe = "0.1"
```

`[build-dependencies]` supplies `build.rs`. The table shows what the application
itself also needs in `[dependencies]`. Combine rows if you use several features.

| You use | `[dependencies]` needs |
|---|---|
| Plain `include!` of a self-contained codec | No runtime dependency on `ergo-sbe` |
| the `sbe_mod!` macro, a shorter include | `ergo-sbe = "0.1"` |
| Short strings (`CompactString`), cheap string clones (`SmolStr`) or shared buffers (`Bytes`) | Enable the [matching feature](../configuration/feature-integrations.md) on `ergo-sbe` in both sections |
| the generator at run time, with no `build.rs` | `ergo-sbe = "0.1"` ([Codegen as a library](../../samples/codegen-library.md)) |

`"0.1"` accepts any 0.1.x release, and any 0.x release may break the API.
Commit `Cargo.lock`, or pin one release with `"=0.1.N"`.

Which sample uses which set-up: [Build patterns](../../samples/build-patterns.md).
