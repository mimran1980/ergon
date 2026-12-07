# The actual working loop

The agent interface was Claude Code CLI. Early on I ran DeepSeek and GLM
through it with custom endpoints; later the models behind it were Claude
models (see [tools and models](tools-models-and-what-each-contributed.md#tools-models-and-what-each-contributed)).

The work ran on a Mac mini at home. I connected with JetBrains RustRover
Remote Development, the Claude Code app and ordinary SSH, and used
[Herdr](https://herdr.dev/), an agent-aware persistent terminal multiplexer,
so a session survived disconnects. That made long-running work convenient, not
unattended. There were two review modes:

1. **Output review.** Let the agent finish a small change, generate codecs and
   run checks, then inspect the resulting API and behaviour.
2. **Live intervention.** Watch the edits, stop the agent when the approach is
   visibly wrong, explain the correction, and let it continue.

A typical successful loop:

1. I describe one concrete behaviour or API improvement.
2. The agent adds or updates focused tests.
3. The agent changes the generator, regenerates and compiles the Rust output.
4. It runs the relevant unit and parity tests, and the benchmark gate for
   hot-path changes.
5. I inspect the generated API, bytes, failures and benchmark result.
6. I give a specific correction and repeat.

The short feedback loop mattered more than one-shot model intelligence.
