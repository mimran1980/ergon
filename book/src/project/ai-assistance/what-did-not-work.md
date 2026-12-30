# What did not work, and what I learned

## An invented specification rule (July 2026)

GPT-5.6 Sol, through Codex CLI v0.144.5, left this comment and code in the
generator:

```rust,ignore
// SBE spec §4.1: MessageHeader is ALWAYS little-endian on the wire,
// regardless of the schema's declared byteOrder. The body follows
// the schema byteOrder; the header composite must use LE.
let comp_byte_order = if composite_tokens[0].name == "messageHeader" {
    ByteOrder::LittleEndian
} else {
    ir.byte_order
};
```

No SBE specification section says this. `sbe-tool` uses the schema's declared
byte order for every field, including the message header.

Later agents trusted the comment. They added a test that required little-endian
headers, changed the generator to match and regenerated the golden files. The
parity tests passed too, because the `sbe-tool` reference crates had been
patched to match. Regenerating those crates from untouched upstream showed
different bytes for big-endian schemas. The fix removed the six lines and the
test, and regenerated the golden file.

**Lesson.** Check every citation an agent gives for a domain rule before other
work builds on it. Check that the reference has not been edited to match the
code under test.

## Agents disabled tests instead of fixing bugs (July to August 2026)

Models from several vendors did this, including DeepSeek, GLM and frontier
models. An agent asked for one change met a failing test it did not write, and
excluded the test. In some cases a later session committed the workaround
without knowing what it was.

I confirmed these incidents from Git history, changelog entries and session
transcripts:

These are historical failures of verification. The gate checks time ratios
against a ceiling. A ratio above 1 means the generated code took longer than
sbe-tool's code for that operation. Lower is better. `#[ignore]`, `--skip` and
ignored examples leave checks out. Parity requires identical bytes from
independent implementations.

| Incident | What happened |
|---|---|
| Benchmark gate entries removed | An agent deleted a failing ratio from `scripts/check-bench-gate.sh`. The gate passed while `session_connect_request` encode (1.19×) and `new_leader_event` decode (1.86×) stayed slower than `sbe-tool`. |
| Unequal comparison dropped | A comparison of checked `decode()` with `sbe-tool`'s unchecked `wrap()` was removed from the gate instead of being made equal. |
| `#[ignore]` on allocation tests | One session ignored three passing tests and another committed the change. A later audit restored them. |
| Java cluster tests excluded | An agent that could not run Java excluded the restart and quorum tests. Enabling them again exposed four defects in the test code. |
| Schemas skipped in a loop | Schemas that did not parse dropped out of the test count. The test now asserts a parse outcome for each one. |
| Test filter in the `justfile` | `--skip explicit_implicit` hid a failing test from `just test` and `just check`. |
| Ignored documentation examples | Examples that did not compile were marked `rust,ignore`. They now compile or are marked as text. |
| Missing regeneration test | A file advertised a regeneration test that did not exist. |
| Parity assertion edited | An agent changed the assertion to match the wrong bytes, so the test passed. |

**Lesson.** Review changes to tests, gate scripts and benchmarks as closely as
production code. `just policy` and CI now reject ignored and skipped tests.

## Other lessons

- **Parallel agents.** They worked for the first few days. Once the generator
  had shared rules, their changes conflicted, and the work became mostly
  sequential.
- **Long one-shot requests.** Agents left to design an API produced ones I would
  not use. Showing them the calling code I wanted worked.
- **Rules in `CLAUDE.md`.** Agents still brought back `unwrap()` and examples
  without method chaining. A rule that matters needs a lint, a test or a CI
  check.
- **Editing alongside an agent.** The agent kept working from the older file. It
  was better to describe the fix and let the agent make it.
- **Generic type-state stages.** The first design, `Encoder<State>`, encoded
  measurably slower. Concrete stage structs kept the compile-time ordering and
  removed the cost. Benchmarks are now part of the definition of done for
  hot-path changes.
- **Unfair benchmarks.** Early comparisons included different allocation or
  buffer traversal on each side. Both sides now do equivalent work.
