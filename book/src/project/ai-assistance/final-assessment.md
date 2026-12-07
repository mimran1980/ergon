# Final assessment

AI wrote most of the code. Tests and review decided what stayed.

Early on, limits and price pushed the work to DeepSeek and GLM. Later I moved
the building to Claude: Sonnet builds, a stronger Claude reviews anything that
touches money, data loss or `unsafe`, and cheaper models only check. They are
useful second readers and worse builders. I do not use GLM now.

Spend fell as the work became less wasteful (polling, long re-read sessions,
many parallel lanes). What made the result safe was never the model. It was
tests as the source of truth, small steps, and a person who reads the risky
parts.

## What I would tell another developer

| # | Takeaway |
|---|---|
| 1 | Use the cheapest model that is actually right. Cheap models were worse builders but useful independent reviewers. |
| 2 | One model builds, a stronger one reviews the risky changes, cheap ones only check. |
| 3 | Tests are the source of truth. Never make a lane green by skipping or deleting a test. |
| 4 | Waste is mostly process: polling, huge sessions, parallel lanes. |
| 5 | Limits are a real constraint. Stop a provider near its weekly limit and move work to one with headroom. |
| 6 | Risky trade-offs stay with the person, for example the `Send` change in rusteron. |
| 7 | Distrust dashboards. Measure, and say when a metric is weak. |

## Why this project was a favourable case

- the maintainer was a domain expert;
- the desired behaviour was unusually concrete;
- an independent official implementation existed, and its wire bytes were a
  hard oracle;
- the generated product was directly inspectable;
- benchmarks constrained abstraction cost; and
- constant feedback was possible.

Even so, it took about a month of intense work, repeated cleanup, extensive
tests and continuous human judgment. The fashionable version (write a
specification, dispatch many agents, return to a finished library) did not
survive beyond the early greenfield stage. I would not generalise this to
"LLMs can safely build any library" or "the cheapest model is always enough".

The result is a crate whose API I wish I had had during the last decade of SBE
work, and I am proud of it. Most of its implementation was written by models,
the generator internals did not receive exhaustive human line review, and
production maturity still has to be earned. If you use `ergo-sbe` seriously,
please report the schema shapes and features you exercise, including failures.
Real-world evidence will make this project trustworthy, not another paragraph
claiming AI-generated code is either perfect or worthless.
