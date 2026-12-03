| Tab | Subcommand | Aeron 1.54.3 tool | Shows |
|---|---|---|---|
| Counters | `counters` | AeronStat | every counter: value, change per second, change since the mark |
| Streams | `streams` | StreamStat, BacklogStat | one row per stream: every position, backlog, the slowest subscriber and the publisher's headroom |
| Errors | `errors` | ErrorStat | distinct errors with their count, first and last time |
| Loss | `loss` | LossStat | per stream: gaps and bytes lost |
| Driver | `driver` | DriverTool (pid, CnC metadata) | pid, versions, buffer lengths, heartbeat age |
| Messages | `messages` | none (LogInspector reads the same log file, offline) | one stream's messages, read from its log file with no subscription, decoded with the schemas given; counts per message type |
| Recordings | `recordings` | none (the archive client's listRecordings and position queries) | an archive's recordings from its control session, read requests only: positions, start and stop, stream, channel, session; each active recording's lag |
| Payload | `replay` | none (the archive client's startReplay) | one recording's messages, replayed through the control session and decoded with the schemas given; live while it records |
| Archive dir | `archive-dir` | ArchiveTool (describe, describe-all, count-entries, capacity, pid, errors, dump, verify without marking) | an archive directory read as files, never written: catalogue, mark file, segment files, disk use and time until full |
