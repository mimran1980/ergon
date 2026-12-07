# A practical playbook for other developers

This project is not a universal recipe. The conditions were unusually
favourable. It does suggest a method for projects where you already understand
the domain and can make correctness observable.

## 1. Choose a problem with an oracle

The best agent task is one whose result can be disproved. Here official SBE
bytes were the strongest oracle, with round trips, exact lengths, allocation
counts and benchmarks as further signals. Before delegating, ask what turns a
model's mistake into a concrete failure. If the answer is "a person will
eventually notice", the feedback loop is too weak.

## 2. Keep domain authority with a person

An agent can implement a wrong specification extremely well, and tests derived
from the same wrong specification will pass. The responsible person must be able
to explain the invariant and reject a polished but wrong API. Do not ask a model
to learn the domain and build the generator at the same time.

## 3. Define the observable contract first

Say what the calling code should look like, which illegal sequence should fail
to compile, or which exact bytes should result. "Make it idiomatic" gave the
agent too much freedom and an ugly API. A good task states a representative
input, the public call site, the expected output or failure, the invariant, the
tests that must pass and any benchmark or allocation condition.

## 4. Review the artefact closest to the contract

Reviewing every generated line is ideal but often impractical, and pretending it
happened is worse. I reviewed emitted Rust, API shape, stage transitions, bytes,
exact lengths and performance more deeply than the `syn`/`quote` machinery. Say
what that leaves unreviewed: behavioural evidence narrows a trust boundary, it
does not remove it.

## 5. Prefer independent references over self-consistency

A codec that encodes and decodes its own wrong format passes every round trip.
Compare against an official implementation, a fixture from another language, a
conformance suite, a hand-calculated example or an external validator. Check
that the reference itself has not been edited to match the code under test.

## 6. One builder, a stronger reviewer, cheap checkers

Use the cheapest model that is actually right. Have one model build and a
stronger one review the changes that touch money, data loss or `unsafe`. Cheaper
models make useful independent reviewers but worse builders, so they should check
and not own code. Several models agreeing that code looks right is weaker than
one official byte comparison.

## 7. Keep loops short and mostly sequential

Parallel agents suit independent research or isolated files. They hurt when
several branches change the same generator conventions. Test, edit, regenerate,
run, inspect, correct. Stopping an agent after minutes beats reviewing an hour of
coherent but unsuitable work. Give one editor ownership of an active change;
silent human edits make the agent's context stale.

## 8. Treat agent guides as memory, not enforcement

`CLAUDE.md` accumulated project preferences, but the agents still reintroduced
`unwrap()` and non-chained examples. Promote important rules to something
executable: a compiler error, lint, compile-fail test, source scan, golden file or
CI check. Instructions influence probability, automation changes the acceptance
boundary. Make CI reject skipped, ignored and filtered tests mechanically.

## 9. Put performance in the definition of done

Benchmark performance-sensitive abstractions from the start, not after the API
hardens (the generic type-state design taught me this the expensive way). Benchmark
equal work: a comparison is meaningless if one side validates less or encodes
fewer fields.

## 10. Treat unsafe as an experiment

Try unsafe variants, measure them, and remove the ones that do not help. Each
retained block needs a stated invariant, a place where it is established, tests
around the boundary, a measured reason to keep it unless borrowing requires it,
and a clear split between checked and trusted entry points. "The model wrote it"
is neither a safety proof nor a reason to reject it.

## 11. Compact with a handoff

Long context held rejected designs, benchmark history and style corrections.
Compact at a real task boundary and keep decisions and reasons, invariants, known
failure modes, the commands that prove completion, current benchmark baselines
and unfinished work.

## 12. Waste is mostly process

Spend fell when I stopped polling, ran fewer long sessions that re-read
everything, and ran fewer parallel lanes, not when I changed model. Limits are a
real constraint: stop a provider near its weekly limit and move work to one with
headroom. Distrust dashboards; measure, and say when a metric is weak.

## 13. Separate the harness from the model

The harness gives file access, tools and sessions. The model behind it is a
separate fact. "I used Claude Code" is not a complete provenance statement.

## 14. Stop if you cannot explain the result

The person merging should be able to say what requirement changed, why the
implementation satisfies it, what evidence would fail if it were wrong, which
surfaces remain unreviewed and what risk remains. "The agent seemed confident and
its own tests passed" is not an explanation.

## 15. Publish the uncomfortable facts

State how much code was generated, where human review concentrated, which models
and harnesses were used, which evidence is independent, and why the maturity
label remains. Users deciding whether to put a codec near money deserve that.
