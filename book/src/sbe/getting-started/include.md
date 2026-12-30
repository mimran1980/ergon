# Include generated code

| Where `build.rs` wrote the module | How to load it in the application |
|---|---|
| `.write_to_out_dir()` in Cargo's build directory | `include!` for a build-only dependency or `ergo_sbe::sbe_mod!` for a shorter call with a normal dependency too |
| `.write_to("src/generated")` in the source tree | `#[path]` to point the module at an editor-visible file |

`include!` needs only the build dependency:

```rust,ignore
#[allow(unused, clippy::all)]
mod messages {
    include!(concat!(env!("OUT_DIR"), "/messages.rs"));
}
use messages::*;
```

`sbe_mod!` expands to that module and turns off the lints generated code trips.
It needs `ergo-sbe` in `[dependencies]` as well, for the macro only:

```rust,ignore
ergo_sbe::sbe_mod!(messages);
use messages::*;
```

Use `#[path]` for a file in your source tree. The feature-tour sample lets
your editor open it directly.

```rust,ignore
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:include_build_dep_only}}
```
*(From `sbe-feature-tour/src/lib.rs`.)*

**Give the generated file a module of its own, with no hand-written code in
it.** The decoders read their fields without bounds checks, trusting the offsets
their checked constructors proved. Code in the same module could reach their
private fields and build or move one past the buffer.
