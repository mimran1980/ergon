# AI assistance: how `ergo-sbe` was built

`ergo-sbe` was developed with heavy AI assistance. Most of the implementation,
tests, benchmarks, samples, and documentation were written by coding agents. I
did very little direct coding.

I am saying that at the beginning because this is not a conventional project
with a little autocomplete around the edges. If you do not want to use software
written substantially by LLMs, stop here. This is probably not the right
project for you.

That warning is not an apology, and this page is not marketing. It is a
disclosure of:

- why I chose this project;
- what I knew before the models became involved;
- what I asked the models to do;
- what I did and did not review;
- how the generated codecs were verified;
- where the workflow worked and where it failed;
- which tools and models were used;
- what the work actually cost;
- why the crate is still labelled experimental; and
- what I would expect before using it in a financial system.

The short version is:

> I supplied the SBE domain knowledge, requirements, API judgment, corrections,
> acceptance criteria, and release decisions. Coding agents supplied nearly all
> of the implementation. I reviewed the generated Rust API and output far more
> closely than I reviewed the `syn`/`quote` generator implementation. The
> observable output is constrained by extensive tests, live byte-for-byte
> comparisons with official `sbe-tool` Rust codecs, official fixtures,
> compile-fail proofs, allocation checks, and performance gates. That is strong
> evidence, but it is not a substitute for independent production use.

This account started with the initial intensive development period (to July
2026) and has been updated since. Prices, model names, repository state and my
process change. Treat dated figures as a historical record, not a permanent
promise.

## Read this first

This article is long because “AI-assisted” is too vague to be useful on its
own. If you only have a minute, these are the facts that should determine
whether you continue evaluating the crate:

| Question | Short answer |
|---|---|
| How much was written by AI? | Most of the implementation, tests, benchmarks, samples, and documentation. I did very little direct coding. |
| What was the human contribution? | More than a decade of SBE experience, the product requirements, API judgment, domain corrections, acceptance criteria, and release decisions. |
| What received human review? | Primarily the generated Rust API and source, encoded bytes, test failures, and benchmark results, not an exhaustive line-by-line audit of the `syn`/`quote` generator internals. |
| What independently constrains the output? | Official `sbe-tool` byte-for-byte comparisons, Java-produced fixtures, upstream schemas, compile-fail proofs, property tests, exact-length checks, allocation tests, and performance gates. |
| Is it production-proven? | No. It remains experimental 0.x software. Production users should validate their own schemas, versions, message shapes, and traffic. |
| What did development consume? | Roughly one month of intensive work for the initial `0.1.0` release. The [cumulative token table](ai-assistance/cumulative-token-usage-since-2026-06-28.md#cumulative-token-usage-since-2026-06-28) is the per-model record. It counts all agent use on the development machines, so it is an upper bound for this project. |
| What did it cost? | I did not track it as one number. The cumulative token table is priced per token, covers all agent use on the development machines and is not a bill. Real spend was a few monthly subscriptions plus pay-as-you-go top-ups. |
| Which model did the work? | It changed. Limits and price first pushed the work to DeepSeek and GLM. Later Claude Sonnet built, a stronger Claude reviewed anything touching money, data loss or `unsafe`, and cheaper models only checked. I do not use GLM now. See [tools and models](ai-assistance/tools-models-and-what-each-contributed.md#tools-models-and-what-each-contributed). |


## Contents

1. [Cumulative token usage (since 2026-06-28)](ai-assistance/cumulative-token-usage-since-2026-06-28.md#cumulative-token-usage-since-2026-06-28)
2. [Why this page exists](ai-assistance/why-this-page-exists.md#why-this-page-exists)
3. [What I was trying to build](ai-assistance/what-i-was-trying-to-build.md#what-i-was-trying-to-build)
4. [Why I chose it as an AI experiment](ai-assistance/why-i-chose-it-as-an-ai-experiment.md#why-i-chose-it-as-an-ai-experiment)
5. [Authorship](ai-assistance/authorship-what-was-mine-and-what-was-generated.md#authorship-what-was-mine-and-what-was-generated)
6. [What I reviewed, and what I did not](ai-assistance/what-i-reviewedand-what-i-did-not.md#what-i-reviewed-and-what-i-did-not)
7. [The actual working loop](ai-assistance/the-actual-working-loop.md#the-actual-working-loop)
8. [How the project evolved](ai-assistance/how-the-project-evolved.md#how-the-project-evolved)
9. [What the Git history shows](ai-assistance/what-the-git-history-shows.md#what-the-git-history-shows)
10. [What did not work, and what I learned](ai-assistance/what-did-not-work.md#what-did-not-work-and-what-i-learned)
11. [Verification](ai-assistance/verification-why-the-tests-matter-so-much.md#verification-why-the-tests-matter-so-much)
12. [Performance](ai-assistance/performance-was-part-of-correctness.md#performance-was-part-of-correctness)
13. [Unsafe code and the trust boundary](ai-assistance/unsafe-code-and-the-trust-boundary.md#unsafe-code-and-the-trust-boundary)
14. [Tools and models](ai-assistance/tools-models-and-what-each-contributed.md#tools-models-and-what-each-contributed)
15. [Long context, O(n²), and caching](ai-assistance/long-context-the-on2-mental-model-and-caching.md)
16. [A practical playbook](ai-assistance/a-practical-playbook-for-other-developers.md#a-practical-playbook-for-other-developers)
17. [Why the crate is experimental](ai-assistance/why-this-crate-is-still-experimental.md#why-this-crate-is-still-experimental)
18. [What production users should verify](ai-assistance/what-a-prospective-production-user-should-verify.md#what-a-prospective-production-user-should-verify)
19. [AI-assisted contributions](ai-assistance/ai-assisted-contributions.md#ai-assisted-contributions)
20. [Final assessment](ai-assistance/final-assessment.md#final-assessment)
