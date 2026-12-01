| Tab | Subcommand | Aeron 1.54.3 tool | Shows |
|---|---|---|---|
| Counters | `counters` | AeronStat | every counter: value, change per second, change since the mark |
| Streams | `streams` | StreamStat, BacklogStat | one row per stream: every position, backlog, the slowest subscriber and the publisher's headroom |
| Errors | `errors` | ErrorStat | distinct errors with their count, first and last time |
| Loss | `loss` | LossStat | per stream: gaps and bytes lost |
| Driver | `driver` | DriverTool (pid, CnC metadata) | pid, versions, buffer lengths, heartbeat age |
| Messages | `messages` | none (LogInspector reads the same log file, offline) | one stream's messages, read from its log file with no subscription, decoded with the schemas given; counts per message type |
