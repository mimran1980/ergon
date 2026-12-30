# AI assistance: how `ergo-sbe` was built

Coding agents wrote most of the implementation, tests, benchmarks, samples and
documentation. I did very little direct coding. If you do not want software
written mostly by LLMs, this is not the right project for you.

SBE means Simple Binary Encoding. The generator turns its schemas into Rust.
`syn` and `quote` are tools for working with Rust syntax. The answers
distinguish my decisions from the code the agents produced.

| Question | Answer |
|---|---|
| What did I do? | I have used SBE for more than a decade. I set the requirements, chose or rejected each API, corrected domain mistakes, set the acceptance criteria and made the release decisions. |
| What did the agents do? | They wrote nearly all of the `syn`/`quote` generator and most of the tests, benchmarks, samples and prose. They also proposed Rust designs, such as the concrete named stage structs. |
| Is it proven in production? | No. It is experimental 0.x software. |
| How long did it take? | About a month of intensive work for the initial `0.1.0` release. |
| What did it cost? | I did not track one number. I paid for monthly subscriptions and pay-as-you-go top-ups. The [token table](ai-assistance/cumulative-token-usage-since-2026-06-28.md) prices all agent use on the development machines, including other work, so this project used less than it shows. |
| What went wrong? | Agents invented a specification rule and disabled failing tests. See [what did not work](ai-assistance/what-did-not-work.md). |

## What I reviewed

I reviewed what the generator produces: the generated Rust source and API,
encoded bytes, exact lengths, errors on malformed buffers, allocations and
benchmark results.

I did not review the generator line by line. A schema shape that no test covers
can still expose a generator defect.

## What checks the output

- The tests encode the same values with `ergo-sbe` and with codecs from the
  official `sbe-tool`, and require identical bytes. Start with
  [`sbe_tool_wire_parity_test.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/tests/sbe_tool_wire_parity_test.rs)
  and [`sbe_tool_multi_schema_wire_parity_test.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/tests/sbe_tool_multi_schema_wire_parity_test.rs).
- Other tests use schemas from the upstream SBE project and official fixtures
  produced by Java.
- Compile-fail tests prove that illegal stage order and use after consume do
  not compile.
- Property tests, truncated and malformed buffers, acting-version cases,
  exact-length checks and a counting allocator cover the rest.
- A benchmark gate compares hot paths with `sbe-tool` output. Its ceilings and
  exceptions are in [`BENCHMARKS.md`](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md).

`unsafe` code stays only where Rust's borrowing needs it or a repeatable
benchmark justifies it. I had the agents try more unsafe optimisations and
removed the ones that did not help.

## Which models did the work

Building means writing code or tests. Review means checking another agent's
work. The stages describe how I assigned tasks. I did not run a controlled model
comparison here.

| Stage | Model | Role |
|---|---|---|
| Early parallel work | DeepSeek V4 Flash | Building |
| Later sequential work | DeepSeek V4 Pro | Building |
| Early implementation | GLM-5.2, GLM-4.7 | Building. Not used now. |
| Additional reviews and experiments | Claude, OpenAI, Grok | Review |
| Late November onwards | Claude Sonnet | Building |
| Late November onwards | A stronger Claude | Review of changes that touch money, data loss or `unsafe` |
| Checking | Cheaper models | Independent review only. They were worse builders. |

I moved to DeepSeek when I hit subscription limits. Its low price for cached
input made long sessions affordable.

## What to verify before production use

The crate stays experimental until independent users report production use with
their own schemas and traffic. Before you depend on it:

1. Generate codecs for your own schemas.
2. Encode the same messages with your existing SBE tooling and `ergo-sbe`, and
   compare the exact bytes.
3. Decode each side's output with the other.
4. Include empty, maximum-sized, nested, ragged and variable-data cases.
5. Test every acting version and schema change you expect to see.
6. Test malformed and truncated frames.
7. Check exact buffer lengths before you use `try_claim` or another zero-copy
   publication API.
8. Benchmark your own hot fields and message shapes.
9. Audit the unsafe assumptions behind the constructors you use: `try_*`, the
   bare names that panic, and `unsafe *_unchecked`. Use `try_*` on untrusted input,
   and prove the layout before any `*_unchecked` call.
10. Run soak tests under real traffic and deployment conditions.
11. Run your migration tests again on every upgrade.

Pin the version. Please report the schema shapes and features you use, and any
failures.

## AI-assisted contributions

You may use AI for a contribution, but you must understand the change. For a
generator or wire-format change, explain the SBE rule it relies on. These help
more than a large patch:

- a real schema and a minimal reproduction;
- the expected official bytes;
- a failing behavioural or parity test; and
- an explanation of the protocol rule.
