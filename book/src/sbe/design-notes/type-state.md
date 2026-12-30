# Type-state and runtime cost

Stage identity adds no runtime tag. The named structs carry buffer and cursor
state; markers such as `HeaderPresent` are zero-sized. A transition moves that
state into the next concrete type:

```rust,ignore
(buf, msg_offset, offset)  +  PhantomData / zero-sized stage identity
```

No heap, no vtable, no enum discriminant, no branch on the stage:
the stage is the type, so the methods that exist are the ones legal at
that point. Inlining can remove the intermediate moves. Decoder stages also
carry acting version and block length; dynamic group callbacks check that the
returned completion belongs to the supplied entry.

The sbe-tool gate compares two different codecs, so it cannot isolate the
cost of type-state, and no benchmark here measures that cost on its own. A
measurable type-state tax would be a codegen defect. Gate and method:
[Benchmarks](../benchmarks.md).

Named stages (`CarEncoder`, `CarAfterFuelFigures`, `CarComplete`) are
the type-state pattern. The other spelling is `Encoder<'a, Stage>` with
phantom markers. This crate uses named stages; the two were not compared.

| What the compiler tracks | Generated representation | Effect on the calls you can make |
|---------|--------|-----|
| Order of groups and length-prefixed fields (var-data) | Named struct per stage | A wrong-order call gives Rust error E0599 (no such method on this stage) |
| Header written or skipped | `H: HeaderState` on every stage | Use `HeaderPresent` (default) for a full frame or `HeaderAbsent` for a body-only write |
| Fixed block complete | `F: FieldsState` on the root encoder | `fixed` changes `FieldsUnfixed` to `FieldsFixed`. Full byte views also require all tails to be complete |
| Checks for fixed-size groups | `const CHECKED: bool` on every stage | Keep `true` unless the caller of `unsafe wrap_*_unchecked` can prove capacity and exact counts for `false` |

Tail stages drop `F`: they are already past the fixed block.

```rust,ignore
pub struct BookEncoder<
    'a,
    H: HeaderState = HeaderPresent,
    F: FieldsState = FieldsUnfixed,
    const CHECKED: bool = true,
> { /* … */ }
pub struct BookAfterBids<'a, H: HeaderState = HeaderPresent, const CHECKED: bool = true> { /* same layout */ }

impl<'a, H: HeaderState, const CHECKED: bool> BookEncoder<'a, H, FieldsFixed, CHECKED> {
    pub fn bids(self, …) -> Result<BookAfterBids<'a, H, CHECKED>, …> { … }
    // no asks(): bids come first on the wire
}
```

Stage names: `After{GroupPascal}` (`fuelFigures` gives `CarAfterFuelFigures`).
Reserved method names: `reserved_name_clash_test`. Product rationale:
[Wire order](../core-concepts/wire-order-stages.md). Migration:
[Coming from sbe-tool](../getting-started/from-sbe-tool.md).
