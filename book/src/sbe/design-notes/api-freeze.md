# API freeze decisions (pre-1.0)

Deliberate decisions on the generated public surface. Changing any of these
after 1.0 is a major version. Golden file
[`sbe/tests/golden/car_example.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/tests/golden/car_example.rs)
is the artifact for API shape review.

## 1. `wrap` takes message start (not body offset)

The examples use an 8-byte header. All positions are byte offsets into the
buffer. `field_offset` is relative to the start of the fixed body.

| Position for a message | ergo-sbe | sbe-tool Rust |
|---|----------|---------------|
| `wrap` offset | Message start (first byte of header) | Body offset (usually `message_start + 8`) |
| Field bytes | at `message_offset + HEADER_LENGTH + field_offset` | at `body_offset + field_offset` |

**Decision: keep ergon semantics.** One offset works for encode wrap,
`wrap_and_apply_header`, and claim buffers. The cost is the first trap when
[coming from sbe-tool](../getting-started/from-sbe-tool.md): passing `8` for a
frame at zero misaligns every field. The rustdoc of each generated `wrap`,
`wrap_and_apply_header` and `decode` says so.

## 2. `*FixedFields` is intentionally exhaustive

Generated `CarFixedFields` (and peers) are not `#[non_exhaustive]`.

**Decision: exhaustive is a feature.** When the schema adds a fixed field,
every `fixed(&…)` call site must update. Silent `Default` / ignored new
fields would hide schema drift.

## 3. Stage struct naming

Pattern: `{Message}After{GroupPascal}` for intermediate stages,
`{Message}Complete` for the terminal encoder stage; decoder stages use
`{Message}DecoderAfter{…}` similarly. Multi-word group names go through the
same PascalCase path as other types (`fuelFigures` becomes `FuelFigures`, then
`CarAfterFuelFigures`). Reserved-name clash coverage:
`sbe/tests/reserved_name_clash_test.rs`.

**Decision: keep named monomorphic stages** (not `Encoder<State = AfterBids>`).
Rationale: [Type-state design note](type-state.md).

## 4. `_unchecked` companions are a supported opt-in

Decision: supported production opt-in after a proven trust boundary, not
for benchmarks only.

- Default generation exposes the three-tier constructor boundary: `try_*`
  (`Result`), bare `wrap` (panic after extent proof), bare `decode` (panic if
  short, `Err` on wrong template/schema), and `unsafe fn *_unchecked`.
- Before `decode_unchecked`, prove the header identifiers and fixed extent
  with `try_decode`, then the full structure with `verify`. Neither alone
  covers both. Violating an unchecked contract can cause undefined behaviour.
  See the [encoder](../core-concepts/trust-boundary.md#the-unchecked-encoder) and
  [decoder](../core-concepts/trust-boundary.md#the-unchecked-decoder) contracts.
- Hot loops after validation are an intended use case for the
  unchecked lane. Checked constructors remain the default for untrusted input.

See [Trust boundaries](../feature-tour/trust-boundaries.md).

## 5. Header marker default

`H: HeaderState = HeaderPresent` on encoder stages so the common full-frame
path needs no turbofish. Body-only encoding uses `wrap` / `HeaderAbsent`
explicitly.

## 6. `#[non_exhaustive]` policy for generated structs

`{Msg}`, `{Group}` and `{Composite}` stand for generated type names. `Element`
is the group or length-prefixed field just processed. `*` stands for a stage
suffix. **No** means the attribute is absent. Private fields still prevent
outside construction. **Yes** on an enum means callers in other crates must
handle future variants, for example with a wildcard arm.

| Type | `#[non_exhaustive]` | How it is used or why the attribute matters |
|--------|---------------------|-----------|
| `{Msg}FixedFields` | No (exhaustive) | Schema field additions must surface as compile errors (§2 above) |
| `{Msg}Encoder` | No (all fields private to the generated module) | Constructed by the generated `wrap` / `wrap_and_apply_header` |
| `{Msg}Decoder` | No (all fields private to the generated module) | Constructed by the generated `try_decode` / `decode` / `wrap` |
| `{Msg}DecoderAfter{Element}` / `{Msg}DecoderComplete` | No (all fields private to the generated module) | Only reachable through the consuming decoder stages |
| `{Composite}Decoder` | No (all fields private to the generated module) | Constructed by the parent's getter, `try_wrap` or `unsafe wrap_unchecked` |
| `{Msg}After{Element}` | No (all fields private to the generated module) | Only reachable through the consuming tail-stage chain |
| `{Msg}Complete` | No (all fields private to the generated module) | Reachable after writing all tails |
| `{Group}Encoder` | No (all fields private to the generated module) | Constructed by the generated group closure |
| `{Group}Decoder` | No (fields private to the generated module) | Constructed by generated iterator / `wrap` |
| `{Group}EntryComplete` | No (all fields private to the generated module) | Only produced by `complete()` or the entry's last tail method; the `add` closures must return it |
| `{Msg}Message` | No (public fields, exhaustive) | You build it as a struct literal; a new group or var-data field must be a compile error (§2 above) |
| `{Msg}EncodedLength` | No (all fields private to the generated module) | Constructed by `compute_length()` |
| `{Msg}EncodedLengthAfter*` / `Complete` | No (all fields private to the generated module) | Consuming stages, same as encoder |
| `{Msg}Schema` | No (unit struct) | Carries only consts |
| `AnyMessage` | Yes | Match a decoded message by template and allow for new variants |
| `ConnectStep` | Yes | Match progress during a cluster client's asynchronous connection and allow for new steps |
| `GenerateError` | Yes | Future validation variants are additive |
| `ParseError` | Yes | Handle input failures (`Io`) and errors in included files (`Include`) with a fallback for new errors |

**Decision.** Keep codec state private so callers cannot invalidate the
bounds proved by the constructors. Keep `FixedFields` and message holders
public and exhaustive so a new field breaks incomplete struct literals.
