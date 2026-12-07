# Tools, models, and what each contributed

The harness was Claude Code CLI throughout. It supplied file access, tool use
and session handling. Custom endpoints let it run other vendors' models, so
"I used Claude Code" says nothing about which model wrote the code.

| Stage | Model | Why |
|---|---|---|
| Early, parallel subagent work (UltraMode) | DeepSeek V4 Flash | UltraMode treated one model slot as Sonnet. My endpoint configuration mapped that slot to Flash, so most early parallel work ran on it. |
| Later, sequential implementation | DeepSeek V4 Pro | The codebase became too coupled for parallel work. I kept the main session on Pro. |
| Early implementation | GLM-5.2, GLM-4.7 | Coding plan (receipts: Pro $64.80 on 2026-06-23, then Max $83.52 on 2026-06-25). I still hit its limits. Not used now: my rule is never GLM. |
| Additional reviews and experiments | Claude, OpenAI, Grok | Paid access. Their reviews were sometimes a little stronger but raised the same categories of issue as the DeepSeek reviews. |
| Late November onwards, building | Claude Sonnet | I moved the building to Claude. |
| Late November onwards, risky changes | A stronger Claude | Reviews anything touching money, data loss or `unsafe`. |
| Checking | Cheaper models | Independent reviewers and checkers. They were worse builders, so they do not own code. |

## Why DeepSeek came first

I never planned to use DeepSeek. During the intensive development period I
repeatedly hit five-hour or weekly subscription and coding-plan limits.
Waiting for a reset would have stopped the work, so I connected Claude Code to
DeepSeek's pay-as-you-go API and carried on. What began as overflow capacity
became the main implementation workhorse for that period, mainly because
cache-hit pricing made long agentic sessions affordable.

In that period no task failed on DeepSeek and needed escalating to another
vendor. That was possible because I knew the domain, knew what the correct
result looked like, gave concrete API examples, could inspect the output
quickly, and had tests and benchmarks as tight feedback. It is not evidence
that DeepSeek equals a frontier model for ambiguous, long-horizon work where
the developer does not know the answer.

## Why that changed

Limits and price first pushed work to DeepSeek and GLM. I now use flat-rate
subscriptions, and the Claude weekly limit is the binding constraint. Spend
fell as I stopped wasting tokens (polling, long sessions that re-read
everything, many parallel lanes).

## Reviews are not proof

Cross-model review is useful, but agreement among models is not independent
proof. They can share training patterns and repeat the same plausible
misunderstanding. Official bytes and behavioural tests are stronger evidence.

Token counts per model are in the
[cumulative token table](cumulative-token-usage-since-2026-06-28.md#cumulative-token-usage-since-2026-06-28).
