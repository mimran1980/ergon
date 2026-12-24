# Cumulative token usage (since 2026-06-28)

This ledger counts all agent use on the development machines, including work
outside this project. Figures are per model for Claude Code, Codex and Grok
Build CLI, last read on 2026-12-08. Each is the per-model, per-column
high-water mark of the `ccusage` reads. The tool can only under-report,
because it re-reads local transcripts and old ones are deleted, so the grand
total never falls. Costs are token-priced at
pay-as-you-go API rates, not a bill. Subscription fees are not included.

| Model | Input | Output | Cache Create | Cache Read | Reasoning Output | Total Tokens | Cost (USD) |
|---|---:|---:|---:|---:|---:|---:|---:|
| claude-fable-5 | 403,485 | 1,349,254 | 12,230,126 | 487,557,778 | — | 501,540,643 | $802.28 |
| claude-fable-5-2 | 190,599,981 | 13,805,869 | 3,500,065 | 148,639,004 | — | 356,544,919 | $2,149.20 |
| claude-haiku-4-5-20251001 | 936 | 31,021 | 203,279 | 10,487,325 | — | 10,722,561 | $1.56 |
| claude-haiku-5-5 | 266 | 94,848 | 2,988,426 | 6,080,198 | — | 9,163,738 | $0.62 |
| claude-opus-4-8 | 189,031 | 554,780 | 4,981,359 | 97,619,868 | — | 103,345,038 | $100.90 |
| claude-opus-5 | 13,758,229 | 4,833,901 | 37,960,920 | 3,736,999,202 | — | 3,793,552,252 | $2,418.75 |
| claude-opus-5-5 | 369,866,439 | 217,235,721 | 1,948,464,369 | 56,884,345,121 | — | 59,419,911,650 | $27,442.11 |
| claude-sonnet-4-6 | 1,406 | 233,671 | 986,400 | 34,920,711 | — | 36,142,188 | $19.90 |
| claude-sonnet-5 | 89,066 | 3,012,643 | 31,831,732 | 2,345,896,783 | — | 2,380,830,224 | $625.44 |
| claude-sonnet-5-5 | 104,142 | 39,023,912 | 353,950,666 | 10,104,366,148 | — | 10,497,444,868 | $2,330.30 |
| deepseek-flash | 9,320,036 | 5,146,876 | — | 3,207,710,592 | — | 3,222,177,504 | $28.11 |
| deepseek-v4-flash | 52,791,367 | 17,446,045 | — | 2,734,161,536 | — | 2,802,078,889 | $35.00 |
| deepseek-v4-pro | 85,359,087 | 21,733,136 | — | 24,546,493,056 | — | 24,653,585,279 | $551.30 |
| glm-4.7 | 6,949,701 | 760,380 | — | 268,436,096 | — | 276,146,177 | $35.37 |
| glm-5.2 | 27,277,618 | 3,460,625 | — | 2,274,775,808 | — | 2,305,514,051 | $644.86 |
| gpt-5.5 | 7,380,642 | 366,392 | — | 69,651,456 | 105,368 | 77,503,858 | $92.47 |
| gpt-5.6-luna | 1,754,305 | 188,525 | — | 54,281,984 | 105,116 | 56,329,930 | $36.18 |
| gpt-5.6-sol | 60,170,156 | 5,240,538 | — | 1,520,615,040 | 2,617,722 | 1,588,643,456 | $1,011.83 |
| gpt-5.6-terra | 693,820 | 34,722 | — | 7,463,168 | 16,229 | 8,207,939 | $4.37 |
| gpt-6-astra | 12,112,650 | 867,424 | — | 177,654,656 | 231,434 | 190,866,164 | $310.94 |
| gpt-6.1-sol | 31,984,462 | 3,248,064 | — | 834,639,744 | 995,046 | 870,867,316 | $237.06 |
| gpt-6.2-astra | 113,126 | 5,923 | — | 1,297,408 | 103 | 1,416,560 | $1.66 |
| gpt-6.2-sol | 10,050,835 | 521,957 | — | 168,360,320 | 168,274 | 179,101,386 | $56.66 |
| grok-4.5-build | 10,030,758 | 881,349 | — | 177,071,360 | — | 187,983,467 | $114.67 |
| grok-4.6-build | 44,849,892 | 3,100,656 | — | 812,446,592 | — | 860,397,140 | $293.80 |
| grok-4.7-build | 58,890,234 | 8,855,611 | — | 1,005,219,584 | — | 1,072,965,429 | $256.03 |
| mimo-v2.6-pro | 73,484,742 | 1,497,690 | — | 2,292,630,144 | — | 2,367,612,576 | $72.77 |
| gpt-5.3-codex | 22,573,884 | 2,873,034 | — | 786,800,512 | 1,263,964 | 813,511,394 | $217.63 |
| gpt-5-codex | 9,351,684 | 988,119 | — | 204,395,904 | 689,664 | 215,425,371 | $45.08 |
| gpt-5.1-codex-max | 2,116,543 | 122,477 | — | 45,743,360 | 46,976 | 48,029,356 | $11.63 |
| gpt-5.4 | 1,517,763 | 54,121 | — | 14,817,280 | 24,110 | 16,413,274 | $8.09 |
| gpt-5 | 701,637 | 79,205 | — | 8,801,920 | 51,776 | 9,634,538 | $2.77 |
| mimo-v2.6-flash | 35,077,201 | 1,416,376 | — | 1,290,526,848 | — | 1,327,020,425 | $9.38 |
| gpt-5.4-mini | 122,102 | 4,288 | — | 434,560 | 2,399 | 563,349 | $0.20 |
| **Total** | **1,139,687,226** | **359,069,153** | **2,397,097,342** | **116,361,341,066** | **6,318,181** | **120,261,192,909** | **$39,968.93** |

## What it would cost on one vendor

The same tokens, repriced as if one vendor had done the work. Two stated
equivalences drive it: Opus-class work is the same as GPT `sol`, and Sonnet is
the same as DeepSeek and MiMo. Every other row (Grok, GLM, the other GPT
models, Haiku) stays at its actual cost in both scenarios.

| Class | Rows | Tokens | Actual cost | Claude only | OpenAI only |
|---|---|---:|---:|---:|---:|
| Opus-class | `claude-fable-5*`, `claude-opus-*`, `gpt-*-sol` | 66,813,506,660 | $34,218.79 | $30,856.72 | $21,136.93 |
| Sonnet-class | `claude-sonnet-*`, `deepseek-*`, `mimo-*` | 47,286,891,953 | $3,672.20 | $10,497.09 | $14,959.55 |
| Everything else | not remapped | 6,160,794,296 | $2,077.93 | $2,077.93 | $2,077.93 |
| **Total** | | **120,261,192,909** | **$39,968.93** | **$43,431.74** | **$38,174.40** |

| Scenario | Cost (USD) | Against actual |
|---|---:|---:|
| What was used (mixed) | $39,968.93 | — |
| Claude only | $43,431.74 | +8.7% |
| OpenAI only | $38,174.40 | −4.5% |

How the figures are made:

- Each class is repriced at one blended rate taken from this table, cost
  divided by total tokens, so the token mix of that model carries over.
  Opus-class on Claude uses `claude-opus-5-5` ($0.462 per million tokens);
  Sonnet-class on Claude uses `claude-sonnet-5-5` ($0.222). On OpenAI both
  classes use `gpt-6.2-sol` ($0.316), the newest `sol` row with real volume.
- OpenAI has no cheaper tier in this table with enough volume to price from,
  so the OpenAI-only figure is a floor for the Sonnet-class work, not a
  quote. The Sonnet-class share is what moves the answer: DeepSeek and MiMo
  carried 34.4 billion of those tokens for $696.56, and the whole class costs
  $3,672.20 as used against $10,497.09 or $14,959.55 on one vendor.
- The `sol` rate varies by model, from $0.272 (`gpt-6.1-sol`) to $0.637
  (`gpt-5.6-sol`) per million tokens. Using `gpt-6.1-sol` for the OpenAI
  scenario would lower it, and `gpt-5.6-sol` would raise it.
