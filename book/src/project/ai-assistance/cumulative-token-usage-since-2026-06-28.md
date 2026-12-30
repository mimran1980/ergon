# Cumulative token usage (since 2026-06-28)

This table counts all agent use on the development machines, including work
outside this project. It covers Claude Code, Codex and Grok Build CLI, last read
with `ccusage` on 2026-12-26 on the main machine and on 2026-12-08 on the other.

- Each figure is the highest value read for that model and column. `ccusage`
  reads local transcripts and old ones are deleted, so a later read can be lower.
- Costs use pay-as-you-go API rates. They are not a bill and leave out
  subscription fees.
- About 97% of the tokens are cache reads, because each request sends the
  conversation so far again (until it is compacted). Cache reads are charged at a discount, so they are
  a smaller share of the cost.

> **What this table is:** a count, not a test. It shows how much text the agents read and
> wrote, in tokens (pieces of text, a few characters each), and what that costs at API rates.
>
> **What each row is:** one model. The last row is the total.
>
> **What the columns are:** *Input* is new text sent to the model, *Output* is what it wrote.
> *Cache Create* is text stored for later requests, and *Cache Read* is stored text used
> again. *Reasoning Output* is the model's own working, where the tool reports it apart. A
> dash means that nothing was reported.

Model names are the labels reported by the tools. Total Tokens is the recorded
volume for that model. The columns retain their individual high readings. Cost
is an estimate in US dollars (USD) for all work on the machines. A higher
token count means more use. It says nothing about model quality.

| Model | Input | Output | Cache Create | Cache Read | Reasoning Output | Total Tokens | Cost (USD) |
|---|---:|---:|---:|---:|---:|---:|---:|
| claude-fable-5 | 403,485 | 1,349,254 | 12,230,126 | 487,557,778 | — | 501,540,643 | $802.28 |
| claude-fable-5-2 | 314,939,204 | 23,096,696 | 8,443,030 | 308,228,826 | — | 654,707,756 | $3,626.36 |
| claude-haiku-4-5-20251001 | 936 | 31,021 | 203,279 | 10,487,325 | — | 10,722,561 | $1.56 |
| claude-haiku-5-5 | 406 | 181,810 | 4,023,126 | 7,561,998 | — | 11,767,340 | $0.90 |
| claude-opus-4-8 | 189,031 | 554,780 | 4,981,359 | 97,619,868 | — | 103,345,038 | $100.90 |
| claude-opus-5 | 13,758,229 | 4,833,901 | 37,960,920 | 3,736,999,202 | — | 3,793,552,252 | $2,418.75 |
| claude-opus-5-5 | 369,933,903 | 241,712,366 | 2,054,460,192 | 64,385,801,493 | — | 67,051,907,954 | $30,259.99 |
| claude-opus-5-6 | 82,735 | 57,708,296 | 333,611,058 | 18,778,410,060 | — | 19,169,812,149 | $7,565.46 |
| claude-sonnet-4-6 | 1,406 | 233,671 | 986,400 | 34,920,711 | — | 36,142,188 | $19.90 |
| claude-sonnet-5 | 89,066 | 3,012,643 | 31,831,732 | 2,345,896,783 | — | 2,380,830,224 | $625.44 |
| claude-sonnet-5-5 | 213,070 | 77,623,717 | 579,175,121 | 20,989,937,903 | — | 21,646,949,811 | $4,647.51 |
| claude-sonnet-5-6 | 40,200 | 14,494,150 | 83,455,210 | 6,565,980,114 | — | 6,663,969,674 | $1,134.14 |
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
| gpt-6.2-astra | 9,081,249 | 2,062,211 | — | 690,443,008 | 836,430 | 702,422,898 | $431.31 |
| gpt-6.2-sol | 124,906,165 | 16,840,203 | — | 4,745,753,843 | 7,156,791 | 4,894,657,002 | $967.44 |
| gpt-6.3-astra | 71,402,012 | 5,480,498 | — | 1,824,509,542 | 1,102,721 | 1,902,494,773 | $1,520.24 |
| grok-4.5-build | 10,030,758 | 881,349 | — | 177,071,360 | — | 187,983,467 | $114.67 |
| grok-4.6-build | 44,849,892 | 3,100,656 | — | 812,446,592 | — | 860,397,140 | $293.80 |
| grok-4.7-build | 58,890,234 | 8,855,611 | — | 1,005,219,584 | — | 1,072,965,429 | $256.03 |
| mimo-v2.6-pro | 74,554,228 | 1,514,131 | — | 2,322,879,616 | — | 2,398,947,975 | $73.36 |
| gpt-5.3-codex | 22,573,884 | 2,873,034 | — | 786,800,512 | 1,263,964 | 813,511,394 | $217.63 |
| gpt-5-codex | 9,351,684 | 988,119 | — | 204,395,904 | 689,664 | 215,425,371 | $45.08 |
| gpt-5.1-codex-max | 2,116,543 | 122,477 | — | 45,743,360 | 46,976 | 48,029,356 | $11.63 |
| gpt-5.4 | 1,517,763 | 54,121 | — | 14,817,280 | 24,110 | 16,413,274 | $8.09 |
| gpt-5 | 701,637 | 79,205 | — | 8,801,920 | 51,776 | 9,634,538 | $2.77 |
| mimo-v2.6-flash | 35,991,021 | 1,429,393 | — | 1,324,741,184 | — | 1,362,161,598 | $9.62 |
| gpt-5.4-mini | 122,102 | 4,288 | — | 434,560 | 2,399 | 563,349 | $0.20 |
| **Total** | **1,461,534,687** | **527,610,328** | **3,151,361,553** | **167,409,343,462** | **15,245,746** | **172,562,775,717** | **$58,142.56** |

## What it would cost on one vendor

These are the same tokens, repriced as if one vendor had done the work. The
estimate assumes that Opus-class work equals GPT `sol` work, and that Sonnet
work equals DeepSeek and MiMo work. Every other row (Grok, GLM, the other GPT
models, Haiku) keeps its actual cost.

> **What this table is:** an estimate. No work was run again.
>
> **What each row is:** a class of models whose work is taken as equal. *Rows* names the models
> of the table above that belong to it.
>
> **What the columns are:** the tokens the class used, what they cost, and what the same number
> of tokens would cost at Claude's rate or at OpenAI's rate.

`*` matches the varying part of a model name. “Actual cost” means the mixed
workload at API rates in US dollars. Both alternatives reprice only the first
two classes. The other rows keep their original prices. Lower means cheaper for
this fixed workload.

| Class | Rows | Tokens | Actual cost | Claude only | OpenAI only |
|---|---|---:|---:|---:|---:|
| Opus-class | `claude-fable-5*`, `claude-opus-*`, `gpt-*-sol` | 98,629,033,566 | $46,990.07 | $44,510.49 | $19,494.25 |
| Sonnet-class | `claude-sonnet-*`, `deepseek-*`, `mimo-*` | 65,166,843,142 | $7,124.38 | $13,991.05 | $12,880.37 |
| Everything else | not remapped | 8,766,899,009 | $4,028.11 | $4,028.11 | $4,028.11 |
| **Total** | | **172,562,775,717** | **$58,142.56** | **$62,529.65** | **$36,402.73** |

> **What this table is:** the totals of the table above, set against what was used. A minus
> sign means cheaper.

Compare with the mixed estimate in US dollars. The dash marks that baseline. A
plus means a higher estimated cost. “Only” applies to the two classes repriced.
OpenAI uses the same `gpt-6.2-sol` rate for both. Claude uses separate Opus and
Sonnet rates.

| Scenario | Cost (USD) | Against actual |
|---|---:|---:|
| What was used (mixed) | $58,142.56 | — |
| Claude only | $62,529.65 | +7.5% |
| OpenAI only | $36,402.73 | −37.4% |

For this mix the OpenAI estimate is 37.4% below the mixed baseline and the
Claude estimate is 7.5% above it. The comparison assumes equal work at fixed
token counts. It cannot predict a subscription bill, the number of attempts or
the quality of the result.

### How the estimates use the recorded rates

- Each class uses one blended rate from this table: cost divided by total
  tokens. Opus-class on Claude uses `claude-opus-5-5` ($0.451 per million tokens);
  Sonnet-class on Claude uses `claude-sonnet-5-5` ($0.215). On OpenAI both
  classes use `gpt-6.2-sol` ($0.198), the newest `sol` row with real volume.
- No cheaper OpenAI model in this table has enough volume to price from, so
  Sonnet-class work on OpenAI is priced at the `sol` rate too.
- DeepSeek and MiMo carried 34.4 billion of the Sonnet-class tokens for $697.39.
- The `sol` rate varies by model, from $0.198 (`gpt-6.2-sol`) to $0.637
  (`gpt-5.6-sol`) per million tokens. The OpenAI scenario uses the lowest, so
  an older `sol` model would raise it.
