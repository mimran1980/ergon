# In scripts and pipes

Given a subcommand, `ergo-aeron-tools` prints and exits instead of opening the
screen. Each tab has one, from the same table the screen uses, plus `health`
and `snapshot`:

```text
{{#include ../../../aeron-tools/tests/book/help.txt}}
```

The global flags go before or after the subcommand; `--stream`, `--session` and
`--channel` go after it (before it they are the terminal UI's, and a subcommand
refuses them). `ergo-aeron-tools` is the installed binary ([Install](overview.md#install)).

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
`--explain` adds to each counter what it means, what is normal and worrying,
what to check next, its ids and its links, as text under the table or as JSON
fields ([What each counter means](counters.md)).

## Colour and icons

The screen and the command line use one palette, from the 16 base ANSI colours
(no RGB, no background fills but the selected row), so it reads on a dark or a
light background:

Read the verdict text when colour is absent. Green, yellow and red convey
status. Cyan, dim and bold locate fields. A lagging reader is behind the stream.
A stale reading is out of date.

| Style | Means | Where |
|---|---|---|
| green | healthy, running | an `OK` verdict, a healthy stream, a live or valid recording, `[READ ONLY]`, the `PASSIVE` mode mark |
| yellow | warning, lagging, stale | a `WARN` verdict, a lagging stream or recording, a loss row, `[PAUSED]`, the `CLIENT:` mode mark |
| red | error, dead, invalid | an `ALARM` verdict (bold), a dead stream, an error row, an `INVALID` entry, a watched counter that rose, the `EMBEDDED` mode mark (bold) |
| cyan | ids and names | stream, session, counter and recording ids, field names |
| dim | secondary text | counter types, times, channels, sources, the help line |
| bold | headers | every column header |

A row is **lagging** when its publisher has under half of its window left (or
an active recording is over 1 MiB behind its stream), and **dead** when its
publisher is at its limit or an IPC publication has no subscriber. Each tab
that shows a status has an icon column before its table: Counters, Streams,
Errors, Loss, Driver, Recordings and Archive dir (Messages and Payload have
none).

Choose `--icons nerd` for a Nerd Font (`U+` gives the character code), `emoji`
for pictures, `unicode` for simple symbols or `ascii` for plain text. `auto`
lets the tool choose. Read across for equivalent symbols. The red circle means
live.

| Meaning | `nerd` | `emoji` | `unicode` | `ascii` |
|---|---|---|---|---|
| healthy | U+F00C | ✅ | ✓ | `OK` |
| warning | U+F071 | 🟡 | ▲ | `WARN` |
| error | U+F057 | ❌ | ✗ | `ERR` |
| lagging | U+F017 | 🐌 | ↓ | `LAG` |
| stopped, dead | U+F04D | ⛔ | ■ | `STOP` |
| paused | U+F04C | 💤 | ‖ | `HOLD` |
| live | U+F111 | 🔴 | ● | `LIVE` |
| connected | U+F1E6 | 🟢 | ◆ | `CONN` |
| stream | U+F0EC | 🌊 | ≈ | `STRM` |
| publication | U+F093 | 📤 | ▸ | `PUB` |
| subscription | U+F019 | 📥 | ◂ | `SUB` |
| recording | U+F130 | 📼 | ◉ | `REC` |
| archive | U+F187 | 📦 | ▤ | `ARCH` |
| driver | U+F013 | 🔧 | ⌂ | `DRV` |
| counter | U+F292 | 🔢 | # | `CTR` |

Each set has one fixed width (1 cell, 2 for emoji, 4 for the ASCII tags), and
the icon sits in a column of its own, never inside an aligned number.

`--icons nerd|emoji|unicode|ascii|auto` chooses the set; so does the
environment variable `ERGO_AERON_ICONS`, and the flag wins over it. With
`auto`, which a program cannot do perfectly, it goes by:

1. no UTF-8 locale (`LC_ALL`, `LC_CTYPE`, then `LANG`), or `TERM=dumb`:
   `ascii`;
2. `nerd` when a Nerd Font is **installed** (on macOS a Nerd Font file name in
   `~/Library/Fonts`, `/Library/Fonts` or `/System/Library/Fonts`, one folder
   level deep; elsewhere `fc-list` naming `Nerd Font`, `NFM` or `NFP`, given
   half a second), or `NERD_FONT=1`. The answer is kept 24 hours in
   `icons-probe` beside the history file (`--no-history` and
   `driver terminate` keep none);
3. `emoji` on a terminal known to draw it (`TERM_PROGRAM` of `iTerm.app`,
   `Apple_Terminal`, `WezTerm`, `vscode` or `ghostty`; kitty);
4. otherwise `unicode`.

Installed is not selected: a program cannot read which font the terminal uses.
If the terminal is set to another font, the Nerd icons draw as empty boxes:
give `--icons emoji` (or set `ERGO_AERON_ICONS`) and it stays that way.

Colour on the command line follows `--color auto|always|never`:

- `auto` colours when standard output is a terminal, unless `NO_COLOR` is set
  to anything non-empty. `CLICOLOR_FORCE` (set, not `0`) colours a pipe too;
  `NO_COLOR` wins over it, `CLICOLOR=0` and `TERM=dumb` turn it off.
- `always` colours whatever the environment says; `never` prints plain text
  with no icons.

Colour and the icon column go on tables, `health`, `history` and the archive
commands, only on a terminal or when forced; the icons come from `--icons` or
the detection above. `--format json`, a pipe, and `--color never` print the
plain text the book shows, byte for byte. In the terminal UI `NO_COLOR` keeps
bold, dim and reversed text and drops every colour. Secondary text is dimmed
(SGR 2) in the terminal's own foreground colour, so it reads on any theme. The
`messages` and `log` output print plain; the `archive-dir` segment, frame and
disk tables and `recording-lag` only get a bold header.

`--watch SECONDS` repeats until interrupted. The five [driver commands](driver.md#driver)
print the last rows and stop with exit 1 on a cleared or expired heartbeat. From
the second read on, `per s` is the change per second (a single run, as above,
has no earlier read and prints `-`). `health` reads twice by itself and has no
`--watch`: giving it one is an error. A reader that stops
reading ends the run quietly with status 0:

```sh
ergo-aeron-tools counters --watch 1 | head -1
ergo-aeron-tools streams | jq 'select(.headroom_pct != null and .headroom_pct < 10)'
```

A table cell keeps 160 characters: a longer one ends in `…` and a line on
standard error says so. JSON holds it whole.

A dead driver's rows are printed as read, and only the exit status (1) and a
`driver gone` line on stderr say they are stale. A pipeline hides that status:
`streams | jq` ends with `jq`'s 0 unless the script sets `set -o pipefail` (Bash,
and POSIX `sh` in recent shells). Bash's `${PIPESTATUS[0]}` shows the producer's
status without changing the pipeline's own status. A script must check the
producer's exit status before it trusts the rows, for example by reading them
first. Exit 1 means the driver is gone, exit 2 that the files cannot be read.

```sh
rows=$(ergo-aeron-tools streams) || { echo "streams failed (exit $?): rows are not live" >&2; exit 1; }
printf '%s\n' "$rows" | jq -c 'select(.headroom_pct != null and .headroom_pct < 10)'
```

JSON rows from `streams`, `counters`, `errors` and `loss` have no liveness
marker (`driver` has the `alive` field), so a dead driver's row looks like a live
one's. Under `--watch`, each sample is written as it is read and exit 1 arrives
only when the run ends after the last sample. A consumer that acts on each row as
it arrives can therefore act on a stale final row before it sees that status. A
consumer that needs liveness with every sample runs `snapshot` once per sample
and reads `health.verdict` (`ALARM`, with a `driver gone` reason, for a dead
driver). `snapshot` itself exits 0 whenever the files read.

## Copy and select

The terminal UI captures the mouse (clicks pick tabs, rows and columns), so
the terminal cannot select text while it does. `M` turns capture off, and the
top line says `[MOUSE OFF ...]`; select and copy with the terminal as usual,
then `M` turns it on again. `--no-mouse` starts with it off. The terminal is
given its mouse back when the tool exits.

`y` copies the open message preview, as plain text with no colour, to the
clipboard. It sends the terminal the OSC 52 sequence, which the terminal
decodes itself, so it also works over `ssh` and `kubectl exec`. The terminal
has to accept OSC 52 (some ask for it to be allowed in their settings). Inside
tmux it needs `set -g set-clipboard on`: tmux's manual says its default,
`external`, ignores the sequence from applications.

One copy holds at most 55,000 bytes, which stays within what terminals
accept: a longer preview is cut after a whole line, and the status line says
how many lines were copied. For the whole of a large message, use
`ergo-aeron-tools messages`.

## `health` and `snapshot`

`health` reads twice, `--between MS` apart (default 1000), and prints one
verdict with its reasons ([what it watches](driver.md#health)). `--format json`
also names the driver it judged: `dir`, `pid` and `heartbeat_age_ms`.

```text
{{#include ../../../aeron-tools/tests/book/health.txt}}
```

`snapshot` prints everything as one JSON document (driver, health, streams,
counters, errors, losses and any part of the read that failed), for a support
bundle. `health` exits 0 for `OK` and for `WARN`, and 1 only for `ALARM`; the
`driver` command prints the heartbeat age and `alive`, and exits 1 on a dead
driver. [Debugging with the command line](../debugging.md#is-my-driver-alive)
shows what each prints.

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
standard error: `schemas used with stream N last time: ...`. Aeron's own
messages show by name without it ([built-in
schemas](messages.md#aerons-own-messages); `--no-builtin-schemas` turns them
off).

```text
{{#include ../../../aeron-tools/tests/book/messages.txt}}
```

Use `table` to scan, `json` for scripts, `compact` for a short line, `pretty`
for fields and `raw` to pass bytes to another program. Positions and lengths
count bytes. `seen_ms` is read time in milliseconds. Class describes the schema
match.

| `--format` | Prints |
|---|---|
| `table` (terminal default) | position, time read, length, match class, message and the one-line reading |
| `json` (pipe default) | one object per message with position, `seen_ms`, session, stream, length, class, message, the one-line reading, the JSON payload or inspector output in `reading`, the `schema` that named it and any `cluster_session` header |
| `compact` | the one-line reading |
| `pretty` | where the message sits, followed by indented JSON or one SBE field per line |
| `raw` | each message as a 4-byte little-endian length and its bytes, for pipes and files |

Add `--raw` to `table`, `json`, `compact` or `pretty` to display up to
256 bytes per message in hex and printable ASCII, with `[truncated]` for
omitted bytes. For example, run
`ergo-aeron-tools messages --stream 1001 --format pretty --raw`.

The binary `--format raw` uses framing that `sbe-inspect` detects, so a capture can be decoded later
or elsewhere:

```sh
ergo-aeron-tools messages --stream 1001 --follow --format raw > capture.bin
sbe-inspect schemas/ < capture.bin
```

`--counts` prints the count and average size per message type instead of the
messages (not with `--follow`); `per s` is `-`, or `null` in JSON, because one
read has no rate. `--follow` looks at the driver's heartbeat once a second while
the stream is idle, and ends with exit 1 when the driver is gone. A reader that falls behind the
stream (a slow pipe) skips forward to data the driver still has and says so
on standard error, `fell behind: skipped N bytes ...`, at most once a second;
a stalled pipe never holds the publisher. Bytes the embedded receiver never got
are said the same way, `lost: skipped N bytes ...`. What was not yet said when
the run ends is said then, also when Ctrl-C, SIGTERM or SIGHUP ends it. The run
has 5 seconds from such a signal to end: one still running then, whether stuck
(writing to a pipe or terminal nobody reads) or still writing to a slow reader,
is ended with status 130 and says nothing more. `compact`, `pretty` and `raw`
are for `messages` and `replay`.

`messages` closes the driver's files before it writes what it read, so a
stalled pipe never keeps a deleted log's shared memory. A stream that closed
while the output was stalled ends the run with `the stream has closed`.

`--interpret` shows what each value means beside its raw value, and
`--converters FILE` (or the environment variable `ERGO_AERON_CONVERTERS`)
gives the rules that say so in a TOML file ([what the values
mean](messages.md#what-the-values-mean)), messages nested in var data
included. Without `--interpret`, and with no converters file named, the
output is what it was. The terminal UI shows the meanings without the flag;
`i` hides them.

## `log`

`log --stream N` prints a stream's log file as it lies, `--file PATH` a log
file with no driver ([what it shows](driver.md#log-inspector)). Without
either it takes the driver's only stream, or exits 2 naming them. `--format
table` prints the metadata, then one frames table; `--format json` prints
`{"metadata": {...}}` on the first line, then one `{"frame": {...}}` per
frame header, each with its `index` (term partition), `offset`, the header
fields, `payload` and `note` (why the term's walk stopped there, else
`null`). Each frame prints as it is read, so memory stays flat on a log of
any size. A complete JSON object or array in a single data frame is indented
when the whole payload fits the dump limit and the JSON limits of 16 KiB and
32 nesting levels. Other frames show hex. Use `--raw` for hex and printable
ASCII capped at 256 bytes per frame, with `[truncated]` for omitted bytes.
`--dump BYTES` (default 65536) can lower the cap. `--ascii` selects text,
`--scan-over-zeroes` skips empty slots, and `--dump-all` requests the
entire payload up to the inspector's 8 MiB ceiling.
`--file` refuses anything but a regular file. A live stream's log (`--stream`)
is read for 64 MiB in all, since it can be three 1 GiB terms: the walk then
stops, its last frame's `note` says at which term and offset, and the run
reports `partial data` and exits 0. `--file` is read whole.

The log is open only while a chunk of it is read, never while a frame is
printed. One deleted or replaced under a stalled output ends the run there
(exit status 2); what was printed stands.

```sh
ergo-aeron-tools log --stream 1001 --scan-over-zeroes | jq -c 'select(.frame.type == 1) | .frame.offset'
```

## `driver terminate`

The one write action: refused unless given `--write` and `--confirm
PID@START_MS` with the driver's pid and start time
([how it works](driver.md#terminate)). It is refused with status 2 in
[safe mode](modes.md#safe-mode), which `--safe`, `ERGO_AERON_SAFE`,
`ERGO_AERON_PROD` and a production host name turn on.

```sh
ergo-aeron-tools --aeron-dir DIR driver terminate --dry-run   # the preview and the token; sends nothing
```

The write only asks the driver to stop. Aeron's default configuration denies the
request, so exit 1 means the stop was not confirmed. An accepted request is
irreversible: the driver stops and its clients' in-flight data is lost. Confirm
the driver has stopped before you rely on it. Run it only with the owner's
explicit say-so, on the `--aeron-dir` you named, with the `confirm token` you
read in the preview, never one fetched automatically:

```sh
ergo-aeron-tools --aeron-dir DIR driver terminate --write --confirm PID@START_MS --wait 5000
```

It prints `termination requested ...` on standard output, then `... has
stopped` once the driver is gone; what it prints never changes the exit
status, so a reader that closes the pipe early cannot make it exit 0. The
path of the [action log](driver.md#the-action-log) is named on standard
error. In the terminal UI the same action is behind `--write` and the typed
token ([In the terminal UI](driver.md#in-the-terminal-ui)).

## The archive commands

`recordings` and `recording ID` read an Aeron Archive over its control
session (`--control URI`), `recording-lag` the archive's driver's counters,
and `archive-dir ...` an archive directory's files (`--archive-dir DIR`),
`ArchiveTool`'s read commands among them ([Archive tabs](archive.md)). Each
prints `--format table` or `json` once (no `--watch`). `replay ID` (also
`--control`) prints a recording's messages in the formats of `messages`, and
with `--follow` goes on while it records
([payload](archive.md#payload-replaying-a-recording)).

```sh
ergo-aeron-tools --archive-dir /data/archive archive-dir describe --format json | jq -r 'select(.stream_id == 1001) | .recording_id'
rc=0
ergo-aeron-tools --archive-dir /data/archive archive-dir verify || rc=$?
case $rc in
  0) ;;
  1) echo "Java's verify would mark an entry INVALID" >&2 ;;
  *) echo "the archive could not be read" >&2 ;;
esac
exit "$rc"
```

Read the whole output of `verify`: when a reader closes the pipe early and a
write to it fails, `verify` stops and exits 0. A run that had finished writing
keeps its own status.

## `history`

`history` lists the aeron directories, streams, channels, schema sources,
archive directories and archive control channels used before, newest first,
as a table or JSON lines; `history clear` forgets them; `--no-history` (any
command) reads and writes none ([history](modes.md#history)).

## Exit status

Use the status for the command you ran. Repeated codes have different causes.
Read standard error and the verdict even for 0. A closed pipe can hide a
failure. Status 130 reports interruption.

| Status | When |
|---|---|
| 0 | printed; or a write failed because the reader closed the pipe (a run that had finished writing keeps its own status; not for `driver terminate`); or a followed stream closed; for `driver terminate`, only that the driver stopped: its `cnc.dat` gone, its heartbeat cleared or another driver started there; or its `--dry-run` printed |
| 1 | `driver`, `streams`, `counters`, `errors`, `loss`, `messages`, `log --stream` or `recording-lag` found a cleared or expired driver heartbeat |
| 1 | `health` judged `ALARM`; or `driver terminate` was sent and, after `--wait`, the driver still runs, does not answer (heartbeat stale, files still there: it may be paused) or cannot be read; or an interrupt (`--embedded` only) ended the `--wait`: it prints that the termination was requested and is not confirmed; or `archive-dir verify` found an entry Java's `verify` would mark INVALID |
| 2 | for `archive-dir`, no `--archive-dir`, or a catalogue, mark file or segment that cannot be read or holds a length Aeron never writes (what was printed before it stands); for `recordings`, `recording` and `replay`, no `--control`, a control channel that is not an `aeron:` URI, no archive answering in 10 s, no such recording, an `aeron:ipc` control channel with `--embedded`, or a build without the archive control reader; for `replay`, also a position outside the recording or inside a frame, `--format raw` to a terminal, a schema that does not load, or a replay that the archive fails, never connects or ends short of what was asked (what was printed before it stands) |
| 2 | in embedded mode, the driver did not start, its directory exists, or the channel is refused (`fc=min`, IPC, a spy, a parameter given twice), or `AERON_CONGESTIONCONTROL_SUPPLIER` names a supplier other than `default` or `static`; a `--channel` without `--embedded`; `history` with history off; an interrupt (`--embedded` only) between the two reads of `health --between`, which prints no verdict; no driver could be read at the directory (`health` then prints no verdict, only the reason), or bad arguments (including `health --watch`), or no subcommand with stdout not a terminal (the screen is never written into a pipe); for `messages` and `log`, also a stream that is not there or cannot be chosen; for `messages`, a schema that does not load, or `--format raw` to a terminal; for `log`, a log file that is not a regular file, cannot be read or fails its checks, or is deleted or replaced while being read; for `driver terminate`, a refusal (no `--write`, no `--confirm`, a token that does not match, a driver that is no longer the one read or whose heartbeat is already stale, or an action log that cannot be written, or an interrupt before the request was sent, or `--embedded` with no other driver's directory in `--aeron-dir`: nothing was sent) or a request that could not be written |
| 130 | with `--embedded`, `messages --follow`, `replay`, `k8s` or the terminal UI, the run was still going 5 seconds after SIGINT, SIGTERM or SIGHUP and was ended; its embedded driver's directory is removed first |

Diagnostics go to standard error, one line each, starting `ergo-aeron-tools:`; a
control character in them (a directory name, Aeron's text) shows as `?`.
`health --format json` spells the verdict as the table does (`OK`, `WARN`,
`ALARM`).
