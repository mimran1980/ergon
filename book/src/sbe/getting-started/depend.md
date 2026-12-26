# Depend on the generator

Generated codecs carry their own runtime module, `sbe_rt`, so a build
dependency is enough:

```toml
[build-dependencies]
ergo-sbe = "0.1"
```

Add `ergo-sbe` as a normal dependency too only for what lives in it:

| You use | `[dependencies]` needs |
|---|---|
| `include!` of the generated file | nothing |
| the `sbe_mod!` macro, a shorter include | `ergo-sbe = "0.1"` |
| `CompactString`, `SmolStr` or `Bytes` fields | `ergo-sbe` with [that feature](../configuration/feature-integrations.md) |
| the generator at run time, with no `build.rs` | `ergo-sbe = "0.1"` ([Codegen as a library](../../samples/codegen-library.md)) |

`"0.1"` accepts any 0.1.x release, and any 0.x release may break the API.
Commit `Cargo.lock`, or pin one release with `"=0.1.N"`.

Which sample uses which set-up: [Build patterns](../../samples/build-patterns.md).
