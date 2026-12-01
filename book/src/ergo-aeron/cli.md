# In scripts and pipes

Given a subcommand, `ergo-aeron` prints and exits instead of opening the
screen. Each tab has one, from the same table the screen uses, plus `health`
and `snapshot`:

```text
{{#include ../../../aeron-tools/tests/book/help.txt}}
```

The global flags go before or after the subcommand. Here `ergo-aeron` stands
for `cargo run -p ergo-aeron-tools --bin ergo-aeron --` ([why](overview.md)).

## Formats

`--format table` prints aligned columns, numbers right-aligned, as Aeron's own
tools do; it is the default on a terminal. `--format json` prints one JSON
object per row and line; it is the default in a pipe. Labels, channels and
error text come from the driver: in a table every control character in them
becomes `?` (a tab a space), and in JSON they are escaped.

```text
{{#include ../../../aeron-tools/tests/book/streams.txt}}
```

```text
{{#include ../../../aeron-tools/tests/book/counters.txt}}
```

`counters` takes `--type ID` (0: the driver's system counters), `--stream N`
and `--channel TEXT`; the last two keep stream position counters only.

`--watch SECONDS` prints again every so many seconds until interrupted; from
the second read on, `per s` is the change per second (a single run, as above,
has no earlier read and prints `-`). `health` reads twice by itself and has no
`--watch`: giving it one is an error. A reader that stops
reading ends the run quietly with status 0:

```sh
ergo-aeron counters --watch 1 | head -1
ergo-aeron streams | jq 'select(.headroom_pct != null and .headroom_pct < 10)'
```

## `health` and `snapshot`

`health` reads twice, `--between MS` apart (default 1000), and prints one
verdict with its reasons ([what it watches](driver.md#health)):

```text
{{#include ../../../aeron-tools/tests/book/health.txt}}
```

`snapshot` prints everything as one JSON document (driver, health, streams,
counters, errors, losses and any part of the read that failed), for a support
bundle.

## `messages`

`messages --stream N` prints a stream's messages, read from its log file with
no subscription ([why](passive-tap.md)), decoded with `--schema` (files,
directories, or with feature `http` HTTPS URLs; repeatable). Without
`--stream` it takes the driver's only stream, or names them all and exits 2.
It prints what the driver still keeps of the stream and exits; `--follow`
then keeps printing new messages until interrupted. `--session S` picks one
session of a stream with several. With `--embedded`, `--channel URI --stream
N --follow` joins the stream through the tool's own driver as a guarded
receiver instead ([Attached or embedded](modes.md)); a receiver has nothing
retained, so `--follow` is needed and `--counts` is not offered. Without
`--schema`, a stream or channel read before has its schemas offered on
standard error: `schemas used with stream N last time: ...`.

```text
{{#include ../../../aeron-tools/tests/book/messages.txt}}
```

| `--format` | Prints |
|---|---|
| `table` (terminal default) | position, time read, length, match class, message and the one-line reading |
| `json` (pipe default) | one object per message: position, `seen_ms`, session, stream, length, class, message, the one-line reading and the inspector's own JSON reading |
| `compact` | the one-line reading |
| `pretty` | where the message sits, then one field per line |
| `raw` | each message as a 4-byte little-endian length and its bytes; refused on a terminal |

`raw` is a framing `sbe-inspect` detects, so a capture can be decoded later
or elsewhere:

```sh
ergo-aeron messages --stream 1001 --follow --format raw > capture.bin
sbe-inspect schemas/ < capture.bin
```

`--counts` prints the count, rate and average size per message type instead
of the messages (not with `--follow`). A reader that falls behind the
stream (a slow pipe) skips forward to data the driver still has and says so
on standard error, `fell behind: skipped N bytes ...`, at most once a second;
a stalled pipe never holds the publisher. `compact`, `pretty` and `raw` are
for `messages` only.

## `log`

`log --stream N` prints a stream's log file as it lies, `--file PATH` a log
file with no driver ([what it shows](driver.md#log-inspector)). Without
either it takes the driver's only stream, or exits 2 naming them. `--format
table` prints the metadata, then one frames table; `--format json` prints
`{"metadata": {...}}` on the first line, then one `{"frame": {...}}` per
frame header, each with its `index` (term partition), `offset`, the header
fields, `payload` and `note` (why the term's walk stopped there, else
`null`). Each frame prints as it is read, so memory stays flat on a log of
any size. `--dump BYTES` (default 65536), `--ascii` and `--scan-over-zeroes`
are `LogInspector`'s options; `--dump-all` shows every payload in full.
`--file` refuses anything but a regular file.

```sh
ergo-aeron log --stream 1001 --scan-over-zeroes | jq -c 'select(.frame.type == 1) | .frame.offset'
```

## `driver terminate`

The one write action: refused unless given `--write` and `--confirm
PID@START_MS` with the driver's pid and start time
([how it works](driver.md#terminate)).

```sh
token=$(ergo-aeron driver --format json | jq -r '"\(.driver.pid)@\(.driver.start_ms)"')
ergo-aeron driver terminate --write --confirm "$token" --wait 5000
```

It prints `termination requested ...` on standard output, then `... has
stopped` once the driver is gone; what it prints never changes the exit
status, so a reader that closes the pipe early cannot make it exit 0.
The terminal UI has no write actions yet and refuses `--write`.

## `history`

`history` lists the aeron directories, streams, channels and schema sources
used before, newest first, as a table or JSON lines; `history clear`
forgets them; `--no-history` (any command) reads and writes none
([history](modes.md#history)).

## Exit status

| Status | When |
|---|---|
| 0 | printed; or the reader closed the pipe (not for `driver terminate`); or a followed stream closed; for `driver terminate`, only that the driver stopped: its `cnc.dat` gone, its heartbeat cleared or another driver started there |
| 1 | `health` judged `ALARM`; or `driver terminate` was sent and, after `--wait`, the driver still runs, does not answer (heartbeat stale, files still there: it may be paused) or cannot be read; or an interrupt (`--embedded` only) ended the `--wait`: it prints that the termination was requested and is not confirmed |
| 2 | in embedded mode, the driver did not start, its directory exists, or the channel is refused (`fc=min`, IPC, a spy, a parameter given twice), or `AERON_CONGESTIONCONTROL_SUPPLIER` names a supplier other than `default` or `static`; a `--channel` without `--embedded`; `history` with history off; an interrupt (`--embedded` only) between the two reads of `health --between`, which prints no verdict; no driver could be read at the directory (`health` then prints no verdict, only the reason), or bad arguments (including `health --watch`), or no subcommand with stdout not a terminal (the screen is never written into a pipe); for `messages` and `log`, also a stream that is not there or cannot be chosen; for `messages`, a schema that does not load, or `--format raw` to a terminal; for `log`, a log file that is not a regular file, cannot be read or fails its checks; for `driver terminate`, a refusal (no `--write`, no `--confirm`, a token that does not match, or a driver whose heartbeat is already stale: nothing was sent) or a request that could not be written |

Diagnostics go to standard error, one line each, starting `ergo-aeron:`; a
control character in them (a directory name, Aeron's text) shows as `?`.
`health --format json` spells the verdict as the table does (`OK`, `WARN`,
`ALARM`).
