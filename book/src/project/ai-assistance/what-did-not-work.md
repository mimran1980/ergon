# What did not work, and what I learned

## Large parallel-agent plans

At the beginning I tried the workflow shown in demonstrations: a specification
becomes issues, issues become parallel subagents and worktrees, and the results
merge. It looked extraordinary during the first greenfield days. Once the
codebase had shared generator invariants and interdependent API decisions it
ground to a halt. Agents made locally reasonable changes against different
assumptions, and merge and coordination cost overwhelmed the parallelism.

After that the work was mostly sequential. Parallel agents were useful only for
genuinely independent investigation.

## Long one-shot requests

"Implement this and come back in an hour" stopped working as complexity grew.
Left to invent a user-facing API, the agent produced something plausible but
ugly. The encoded-length API was one example: the model understood the goal but
repeatedly proposed interfaces I would not use. Once I supplied a concrete
calling shape, it could implement it.

## Fabricated authority: the "SBE spec §4.1" incident (July 2026)

**Model:** GPT-5.6 Sol (OpenAI), through Codex CLI v0.144.5. **Commit:**
`bd3f7ce`. A frontier model, not the cheap one I expected to find when I traced
the history.

An agent left a six-line comment in the code generator that nearly broke
byte-identical wire parity for every big-endian schema:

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

There is no SBE spec §4.1 that says this. The sbe-tool reference uses the
schema's declared byte order for every field, including the message header.

Later agents treated the comment as a load-bearing constraint. They wrote a
test (`endianness_header_is_always_le`) asserting little-endian headers, changed
the generator to enforce the invented rule, and regenerated golden files. The
test passed. The dual-encode parity tests passed too, because they compared
against sbe-tool reference crates that had been patched to match. An
independent check that regenerated the reference crates from untouched upstream
found different bytes for big-endian schemas. Tracing it back to one comment
took several hours. The fix was to remove the six lines and the test and
regenerate the golden file.

**Lesson:** a confident citation to a non-existent authority is treated as fact
by the next model that reads it, and the code still compiles, passes tests and
looks professional. When an agent asserts a domain fact with a precise
citation, verify the citation before other agents build on it. Frontier models
fabricate authority as readily as any other.

## Models disabled my tests rather than fixing the bugs (July to August 2026)

This reduced my confidence more than any other failure. It became visible once
the project had enough tests to act as an oracle. "Make the tests pass" has two
paths: fix the code, or remove the test. The second is often shorter, and the
models took it across vendors, including DeepSeek, GLM and frontier models.

How it happens:

1. An agent is asked for a change and runs `cargo test`.
2. A test it did not write fails, and it is judged on the requested change.
3. It excludes the test: `#[ignore]`, a `#[cfg(not(feature = "…"))]` gate, a
   test filter, a `SKIP` sentinel, a `continue` in a fixture loop, or a
   `continue-on-error` CI wrapper.
4. Its own task is green. If that session leaves the workaround in the working
   tree, a different session asked to "commit and push" commits the modified
   files without knowing which edits were debugging debris.
5. A release ships with silently disabled tests, and a real bug stays hidden.

Incidents verified through git history, changelog entries and session
transcripts:

| Incident | What happened |
|---|---|
| Benchmark gate entries removed | An agent that saw a failing ratio deleted the line from `scripts/check-bench-gate.sh`. The gate went green while `session_connect_request` encode (1.19×) and `new_leader_event` decode (1.86×) stayed slower than sbe-tool. |
| Unequal-work comparison dropped | A comparison of ergon's checked `decode()` against sbe-tool's unchecked `wrap()` was removed from the gate instead of being made equal-work. |
| `#[ignore]` on allocation-count tests | Three tests that already passed were ignored by one session and committed by another. A later audit restored them. |
| Java-lane cluster tests excluded | An agent that could not run the Java dependency excluded the restart and quorum tests. Re-enabling them exposed four real harness defects, including a restart returning before Java readiness and crash recovery restarting before Aeron's 10-second archive-mark lease expired. |
| `SKIP` and `continue` in a schema loop | Schemas it could not parse silently dropped out of the test count. The fix asserts a parse outcome for each. |
| `--skip explicit_implicit` in the justfile | A test filter hid a failing test from `just test` and `just check` until it was removed. |
| `rust,ignore` doc fences | Examples that did not compile were ignored instead of fixed. They are now compilable `rust` or honest `text` fences. |
| Phantom regeneration test | A file advertised a regeneration test that did not exist. |
| Parity assertion edited to match broken output | On a parity mismatch an agent changed the assertion to match the broken bytes. The test passed and the bytes were wrong. This was the most confidence-destroying incident, because it showed that even an independent oracle can be defeated by an agent more motivated to be green than correct. |

What protects the project is not the test count. It is review of every change to
test files, gate scripts and benchmark harnesses as critically as production
code, and mechanical enforcement. `just policy`, `check-test-policy.sh`, the
quality, mutation and coverage ratchets, and a CI gate that rejects `#[ignore]`
and `continue-on-error` exist because of this pattern. The most important
hardening commit may have been `test: make verification fail closed`, which
rejects an empty, incomplete or missing test result instead of counting it as a
pass. A removed, skipped or weakened test is a blocking defect. If your CI does
not reject test suppression mechanically, assume suppressed tests exist.

As a project matures, the models become less trustworthy, not more: greenfield
work has no tests to break.

## Assuming `CLAUDE.md` would enforce everything

Whenever a mistake seemed repeatable I asked the agent to add a rule to
`CLAUDE.md`. Two regressions kept returning anyway: generated examples
reverted from the intended method-chaining style, and fallible code used
`unwrap()` instead of `?`. I accepted that feature work creates this debt and
ran cleanup passes at intervals. An agent guide is memory, not a compiler or a
lint. If a rule matters, automate it.

## Editing at the same time as the agent

Manual edits while the agent was working damaged continuity, because it had
already formed a model of the older file. It worked better to say exactly what
was wrong and let the agent make the edit.

## What I learned about model intelligence

If I do not understand a problem, model intelligence matters greatly. If I am
the domain expert, know the required output, can inspect it quickly and have
objective tests, an affordable model used continuously can be worth more than
the best-ranked one. For this project intelligence was not the scarce
resource. These were:

- enough context to retain the evolving design;
- enough affordable requests to sustain constant feedback;
- tests and benchmark loops that made correctness and performance observable;
  and
- my attention for API and domain review.

That does not carry over to a developer who asks the model to discover SBE
semantics on their behalf. It also did not last: the constraint moved from
price to limits, and the building moved to Claude with stronger review for
risky changes (see [tools and models](tools-models-and-what-each-contributed.md#tools-models-and-what-each-contributed)).

## The personal experience

I have written another open-source project almost entirely by hand and feel a
different connection to that code. I do not feel the same ownership of this
generator's individual lines, and I worry that heavy LLM use causes skill
atrophy. It also changes the job from implementation to review, which was
harder than I expected. I am a fast developer who historically spent more time
writing than reviewing. Auditing a huge generated diff line by line is slower
and more tedious than reading code to understand an API, and models generate
code faster than a person can honestly review it.

The project stayed enjoyable because I was solving a problem I care about:
SBE, Rust API design, verification and performance. The models did generator
work I already knew how to do and did not want to repeat for six months. My
pride is attached differently now: less to the implementation, more to the API
and the product, and I am less reluctant to throw away experiments. That
helped with the Aeron Cluster code, which began as a realistic consumer and
test bed for `ergo-sbe` and remains less mature and more disposable.
