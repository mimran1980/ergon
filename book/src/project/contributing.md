# Contributing

Use **Checks** to choose a local `just` command. Start with `preflight` for
quick checks and `test` for the full suite. **Test policy** lists ways a test
can disappear or a failure can be hidden, then the files checked for each
pattern. **CI** (continuous integration) maps the automated workflows to
platforms and tests. `--no-run` builds benchmarks without timing them.

`fmt` checks formatting and Clippy checks Rust code for common mistakes.
HA tests check high availability when a cluster member fails. Miri checks
for undefined behaviour as it interprets Rust. Fuzz replay runs saved inputs
again. Mutation testing changes code to see whether the tests catch the
change. The coverage ratchet blocks a fall below the saved baseline.

{{#include ../../../CONTRIBUTING.md:2:}}
