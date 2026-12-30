# Driver tabs and Aeron's own tools

Use the tab for live inspection or the subcommand for a report. The Aeron column
names the corresponding 1.54.4 utility. `none` means no direct counterpart. A
mark starts a local comparison. Headroom is room left to publish. CnC means
command and control. Listing and replay use an archive client. See [Live
messages](messages.md) for the passive reader.

{{#include ../../../aeron-tools/tests/book/parity.md}}

Use `log` to inspect a buffer. `driver terminate` writes a stop request.
`--confirm` identifies the intended process by id and start time in milliseconds
(`PID@START_MS`). The driver can refuse.

{{#include ../../../aeron-tools/tests/book/tools.md}}

Passive driver checks read `cnc.dat` in the driver's directory (and
`loss-report.dat` for Loss) by offset. A file that is cut short, replaced or
overwritten while it is read ends that read with an error the tool reports
(`the file changed while it was read`), never with a signal. Messages and
`log` also read the stream's log file the same way, and refuse a log that is
a symbolic link. `cnc.dat` and `loss-report.dat` are refused too when they are
a symbolic link or anything but a regular file (a FIFO is not waited for).
Passive reads start no client. [Embedded mode](modes.md) and an
[archive control session](archive.md) do. The tool sends a stop request
only with `--write` and confirmation of `driver terminate`
([below](#terminate)).

`ergo-aeron-tools` checks record and buffer lengths in its positioned reads.
Incomplete counter metadata records, a label outside its record, a value
outside its buffer, or an invalid to-driver ring cause a read error
(exit status 2, `cannot read the Aeron driver at ...: ...`). A
driver that closed cleanly leaves its directory with the
heartbeat cleared, which is `ALARM` (driver gone). A
damaged error log or loss report keeps its readable prefix and names the
first failure in the read's notes, which turn the health line to `WARN`.
A label that is not UTF-8 is shown with
the bad bytes replaced by `U+FFFD`, and warns the same way.

## Passive memory budget

The default passive monitor uses a 192 MiB process budget, leaving 64 MiB
below the shipped DaemonSet's 256 MiB memory limit. The budget reserves room
for message handling, rendering and the runtime.

- Each sample starts with an allowance of about 22 MiB, shared by losses,
  errors and counters in that order, so a flood of counters cannot starve the
  first two.
- Each record is charged before allocating, with room for UTF-8 replacement,
  indexes and output. A record that exceeds the remaining allowance ends that
  section before its body is allocated.
- Each snapshot visits up to 8,192 counter slots and reports a partial read
  when the slot limit or the sample allowance ends the scan.
- Previous samples keep only counter IDs, values and time for deltas.
- Pausing shares the displayed sample while live health continues to update.
- The Archive dir tab's catalogue scan has its own 4 MiB, twice over (the scan
  being built and the previous one kept for growth), kept outside the samples.

The CLI streams its table and JSON rows. A CLI table cell shows at most 160
characters, and subscriber enrichment shows at most 16 subscribers per row.
Stream JSON still includes the positions of all subscribers in the sample. The
terminal limits its materialized table by bytes, keeping the rows the filter and
sort ask for, and shows cells up to 512 characters (a clipped cell ends in `…`
and is not a cut).

A cut means the tool could not include all data. CLI means command line.
Standard error (stderr) is separate from the rows. A JSON snapshot is one
object. Read single-tab output through its last line.

| Output | How it reports a cut |
|---|---|
| Terminal | `[PARTIAL DATA]` when a read, the table or an enrichment was cut, even if health has another warning |
| CLI tables | stderr |
| JSON snapshot | `notes` |
| Single-tab JSON | a final line with `partial: true` and `notes`, when the data or its enrichment was cut |

The IPC tap bounds its subscriber scan at open and on each refresh. It reads at
most 65,536 counter records, 64 per read, and follows at most 256 subscribers of
the stream (each poll reads every one's position). A file with more used
records, or a stream with more subscribers, is a partial scan. The tap reports
it and stops, because it cannot establish a safe read floor.

The tap closes the driver's files between polls and checks their identity when
it reopens them.

The Archive dir tab holds up to 4 MiB of catalogue rows per table copy.
Each refresh covers up to 2 MiB of the catalogue and up to 4,096 catalogue
entries, and inspects up to 8,192 directory entries. It runs at least a
second after the last refresh, reports partial disk totals when a scan stops
early, and computes disk growth only from two complete reads.
A segment file whose recording the stopped scan did not reach is counted as
`segments not checked: scan limit`, never as `segments of no entry`. The
commands that run once (`archive-dir verify`, `segments`, `disk`, `dump`) have
no refresh to bound, so they read every directory entry and every catalogue
entry; only the memory they keep is bounded (about 100,000 segments for
`verify` and `segments`, one record per recording for `disk`). A listing that
outgrows that is not given as whole: `verify` refuses it, and `segments` and
`disk` print what they have, say partial data on stderr and exit 2.

## Counters

One row per allocated counter: id, type id, value, change per second since the
previous read, change since the mark, and label. For running totals, use the
rate or mark to see new events. For a state or position, read the current value.
`Enter` on a row
explains the counter and links it to its owner, stream, recording and
siblings ([What each counter means](counters.md)).

## Streams

One row per stream: session id, stream id, and the channel's transport and
endpoint. The publisher's channel is shown; subscribers may have
written the same channel differently (`aeron:ipc` against
`aeron:ipc?term-length=65536`) and still count on the same row.

Compare byte positions within one stream session. A limit is the furthest
permitted position. The high-water mark includes data beyond gaps. Receiver
position stops at the first gap. Less `behind` and more `headroom %` are better.
IPC is local transport. A spy reads a local network publication.

| Column | From |
|---|---|
| `pub pos`, `pub limit` | the publisher's position and limit: it cannot publish past the limit |
| `snd pos`, `snd limit` | a network publication's sender position and flow-control limit |
| `rcv hwm`, `rcv pos` | a network image's receiver high-water mark and position |
| `subscribers (id@pos)` | up to 16 subscribers on this driver: registration id and position |
| `slowest`, `behind` | the subscriber furthest behind what it follows (the publisher for IPC and spies, the receiver's high-water mark for an image), and by how many bytes |
| `headroom %` | how far the publisher is from back pressure, as a share of its window: `(limit - position) / (limit - base)`; 0 once it has reached the limit |
| `alias` | the channel's `alias=` |
| `writer`, `readers` | the client behind the publisher and each subscriber: its id, then its name when it gave one |
| `channel` | the publisher's channel |

A counter's key holds at most 92 characters of a channel and its label cuts a
longer one too. The channel shown is the longest any counter of that
registration holds; when all of them cut it, it is marked `(cut short)`, and
the alias `.. (cut)` or `(channel cut short)`.

The base is what moves the limit on. On IPC it is the lowest subscriber; on a
network publication it is the lowest of the sender and any spy on this
driver. So an IPC row with headroom near 0 and one subscriber far `behind`
names the subscriber holding the publisher back.

`slowest` is the subscriber with the most bytes `behind` (never below 0: a
subscriber read ahead of its head is 0 behind). When several tie, as when all
have caught up, it is the one at the lowest position, then the lowest
registration id, so the same read always names the same subscriber.

In the terminal UI, `Enter` on a row opens its detail (`]` and `[` scroll it):

Use client ids to find the writer and readers. Position, length and lag are in
bytes. Older heartbeats can indicate a stalled client. The last message's time
records the read, so it cannot give flight time.

| Detail line | Says |
|---|---|
| `publisher` | registration id, client id, client name and Aeron version, position, and the age of the client's heartbeat at that read |
| `subscriber`, one each | the same, how far `behind`, and `SLOWEST` on the one furthest behind (not on a lone subscriber that has caught up) |
| `last message` | position, time the driver was read, length, and the newest message decoded with the schemas (its bytes without one) |

The client behind a position is the owner id of its counter, and its name and
version come from that client's heartbeat counter; a shared publication is
owned by the client that created it. The driver's files hold no process id.
What they do not say is shown as `unknown` or `no name`.

The last message is read from the stream's log file at each read, with no
client and no subscription, looking back at most 1 MiB from the publisher
position (the receiver position for an image). Paused, it is the one at the
paused position. It can be missing: an IPC publication's driver zeroes what
every subscriber has read, and the detail then says it is not in the log. A row
is decoded from the first 16 KiB of the message, as on the Messages tab, and
says so when the message is longer. In [production safe
mode](modes.md) no message is read: the detail shows the clients and the log's
header fields, and `last message` says it is not read.

### Archive streams

`--archive-streams` arranges identified Archive traffic in `streams` and the
terminal UI. Press `A` on the Streams tab to cycle the modes.

Use `show` for the full list, `bottom` to group archive traffic and `hide` to
focus on other streams while retaining problem rows. This changes only the view.

| Value | Identified Archive streams |
|---|---|
| `show` (default) | Appear in their usual place |
| `bottom` | Appear after the other streams, including during a column sort |
| `hide` | Healthy Archive rows are omitted from Streams and the Messages picker |

A local publication, such as a response, replay or recording event stream,
is identified at any stream ID when its publisher owns a live
`archive archiveId=N` heartbeat and an Archive counter with the same Archive ID.
A heartbeat updated during the counter read counts as live for that sample.
Control requests need a matching channel and stream ID and a subscriber owned
by an identified Archive. Where there is a local request publisher, its live
client name must be `archive-client`.

The default passive request pair is `10@aeron:ipc`. Repeat `--archive-control`
to replace that default with independent request pairs. UDP pairs use an
explicit endpoint. The tool compares the channel in the counters without
resolving host names and disregards options such as aliases and term sizing.
`--control-stream` sets the stream ID for an active Archive connection.

```sh
ergo-aeron-tools streams --archive-streams hide \
  --archive-control '710@aeron:ipc' \
  --archive-control '711@aeron:udp?endpoint=127.0.0.1:8010'
```

Application streams, ambiguous rows, warnings and stopped rows stay visible in
Hide. That includes recorded application data, images of remote Archive
responses or events without local publisher evidence, and replays published
through an application-owned Aeron client. If the evidence is incomplete, such
as a truncated counter scan or channel key, the tool keeps the row visible.

The Streams status distinguishes the visible count from the sample total.
In Hide the CLI reports the number omitted on standard error and the picker
reports its own count inside the popup. Selecting a row opens its own channel's
log, including when a hidden row on another channel shares its stream and
session IDs.
If a refresh removes the selected row, its Streams detail pane closes.
The driver health line, `snapshot`, Errors and Loss continue to use the full
sample. Classification reads only the sampled counters, with no client or
subscription.

## Errors and Loss

Errors lists each distinct error the driver logged, with its count and its
first and last time (UTC); a multi-line error is joined with ` | `. Loss
lists, per stream and source, the gaps a receiver filled and the bytes lost.

Both add what the counters say about the ids and channels they name: Errors a
`context` column (the channel's alias, and the client behind a `clientId=` or
`registrationId=` in the text), Loss the `alias` and `clients` of the stream.
An id no counter knows adds nothing.

## Driver

The pid, the Aeron version the driver reports, the `CnC` layout version, the
start time, the age of the driver's heartbeat, the client liveness timeout,
and the buffer lengths. The driver stamps its heartbeat about once a second.
The `alive` field in the table and JSON is false if the driver cleared its
heartbeat or the heartbeat is older than the client liveness timeout.

In that case `driver`, `streams`, `counters`, `errors` and `loss` still print
the rows they read, as the dead driver left them (the last error log and
counters are the post-mortem), report `driver gone` on stderr and exit 1,
including during `--watch`. The exit status and the stderr line say the rows are
not live. An expired heartbeat can also mean the driver is paused.

## Log inspector

`ergo-aeron-tools log --stream N` reads the stream's log file (a publication's,
else an image's) as Aeron's `LogInspector` does, and `--file PATH` reads a
log file with no driver, such as a copy. It prints the log's metadata, each
term partition's tail counter, then every frame header from the start of
each term with its payload:

```text
{{#include ../../../aeron-tools/tests/book/log.txt}}
```

The two unused partitions hold the term ids the driver starts them with, so
their positions are negative, as `LogInspector` shows them. Each term's walk
stops at the first frame that is not whole, with a note: a zero length, a
frame still being written (negative length), a length below the 32-byte
header, or one that runs past the term. A zero length is either not written
yet or already cleaned. An IPC publication's driver zeroes the term right
behind its slowest subscriber, so on a stream whose subscribers keep up the
start of the active term is zeros and the frames lie further on. A network
publication's driver cleans only up to one term length behind the sender's
position (or its slowest receiver's), so the active term's frames stay
readable. `--scan-over-zeroes` skips empty slots
and finds them, and does not print the slots (`LogInspector` prints each). `--dump
BYTES` caps the payload per frame (default: 65536, an MTU; `--dump-all` shows
every byte up to 8 MiB, and a longer frame a damaged or hostile file claims is
cut there and says so) and
`--ascii` prints it as text, every control character as `?`. A complete
JSON object or array in a single data frame is indented within the JSON
size and nesting limits. `--raw` shows up to 256 bytes per frame in hex and
printable ASCII. Frames print one
at a time, the table with fixed column widths, so memory stays flat however
large the log. A file that is not a regular file (a FIFO, a device) is refused.
The metadata is checked before
use (term length and page size powers of two in range, the file length they
make, MTU and window in range), and a log that fails is refused with the
reason. On the Streams tab,
the detail also shows the log's main fields (path, term length, MTU, initial
term id, active index, end-of-stream position and each tail), between the
last message and the row's own columns.

## Terminate

Only `driver terminate` requests a change. Read across for whether you can undo
it and what happens to files and live data if the driver stops. The stop can
lose in-flight data even though it removes no files.

{{#include ../../../aeron-tools/tests/book/writes.md}}

`ergo-aeron-tools driver terminate` asks the driver to stop, as `DriverTool
terminate` does: it writes a terminate command into the driver's to-driver
buffer, so it needs `cnc.dat` writable. It is refused, with exit status 2 and
nothing sent, unless it is given both `--write` and `--confirm PID@START_MS`,
the driver's pid and its start time in milliseconds from the `CnC` file, both
as `ergo-aeron-tools driver --format json` shows them (or `--dry-run`, below). The start time is there
because the pid alone names nothing in a container, where a driver started as
the entry point is pid 1 in every pod. A bare pid, or `1`, is refused with a
message that prints the exact token to use. Without `--write` it is refused
before the driver's files are read; a wrong token (from a wrong
`--aeron-dir`, say) is refused after a read-only read. The pid and start time
are read again just before the request is written, and a driver that
restarted in between is not asked. A driver whose heartbeat is already older
than its liveness timeout is not running: that is refused too, with nothing
sent.

`--dry-run` prints what would be done, the token that confirms it and the
command line that does it, then exits 0. It needs no `--write`, and with it
nothing is ever sent or logged, whatever else is on the command line: no
history is read or written, no file is made in the state directory (the icon
probe's cache included) and no `--embedded` driver is started.
`--write` without `--confirm` prints the same on standard error and exits 2.
It is the tool's own prediction from its read: the driver decides.

`driver terminate` never reads or writes the history or the icon probe's
cache, and never starts the tool's own driver, whatever it ends with. A dry run
and a refusal at the gate touch nothing in the state directory. A real run
that passes the gate still writes its action log there (see below), unless
`--action-log` moves it. Safe mode refuses it before anything is read.

With `--embedded`, nothing is written to the tool's own driver: `driver
terminate` is refused (a `--dry-run` too, before any driver starts), and the
terminal UI offers no action, unless `--aeron-dir` names another driver's
directory. The directories are compared by what they resolve to, so a link or
a `..` does not make the tool's own driver look like another.

### The action log

Every write that passes the gate is logged: an intent line before anything is
sent, a result line after (`done`, `unconfirmed` or `refused`), one JSON
object per line with the time, the action, its target token and the
directory. The file is `ergo-aeron/actions.log` under `XDG_STATE_HOME`, else
`~/.local/state/`, readable by its owner only; `--action-log PATH` moves it,
and `--no-history` does not turn it off. If the intent line cannot be written
and synced, the action is refused and nothing is sent. So is a path that is
not a regular file, is a symbolic link, belongs to another user, gives its
group or others any access, or already holds something that is not an action
log: the tool never appends to other data. A new log's directory is synced
too. A refusal at the
gate (no `--write`, no or wrong token) is not logged, nor is a dry run. An
intent line with no result line means the tool was stopped in between: check
the driver. In a container with a read-only home, point `--action-log` at a
writable volume.

### In the terminal UI

To try it in a checkout of the repository, `just run-sample write` (or `just
run-sample archive write`) opens the terminal UI in write mode on a throwaway
driver that accepts the request; the sample ends cleanly when you terminate it
([steps](https://github.com/mimran1980/ergon/blob/main/samples/README.md#write-mode-just-run-sample-write-just-run-sample-archive-write)).

Start it with `--write` (the top line says `[WRITE]`), open the Driver tab and
press `a` (or `F2`): the menu lists the tab's write actions. `Enter` shows the
preview and a box; type the whole token and press `Enter`. Any other text
keeps the box open and sends nothing; `Esc` cancels. The request runs off the
screen's thread, and a line at the foot says `waiting`, then `done`, `unknown`
or `refused` with the log's path (`Esc` clears it). The write is the command
line's own: the same gate, checks and log. One confirmation sends at most
once, and one write runs at a time. While it waits, `Esc` and `q` do not quit;
`Ctrl-C` does. Quitting, or a signal, before the request is
sent sends nothing and logs `cancelled before sending; nothing was sent`; after
it, it stops the wait, logs it as unconfirmed and prints the line. On the
command line, a signal ends `driver terminate` without `--embedded` at once, so
its log can be left with an intent line and no result line.

One narrow race stays. After that last check, Aeron's own
`request_driver_termination` opens `cnc.dat` again by path to write the
command, and the tool cannot hand it the file it already checked (comparing
the file's device and inode before the write would not help: the swap can come
after the last look). If the driver exits and another starts in the same
directory in those microseconds, the new one receives the request. It still
needs an allowing termination validator to act on it. A script never fetches the
`--confirm` token itself: a person reads this run's token in the preview and
passes it in. Keep the directory dedicated to one driver (no supervisor
restarting a driver there while the request is in flight), and check afterwards,
with `ergo-aeron-tools driver`, that it is the driver you meant that stopped and
no other runs.

The driver decides. Aeron's default termination validator denies every
request. The C driver `aeronmd` started with
`AERON_DRIVER_TERMINATION_VALIDATOR=allow` runs its termination hook, which
stops it; a driver embedded in an application stops only if that
application's hook does. `ergo-aeron-tools` waits up to `--wait MS` (default 5000) and says which
happened: exit 0 only once the driver has stopped (its `cnc.dat` gone, its
heartbeat cleared by a clean close, or another driver started there); exit 1
when it still runs, when it does not answer (its heartbeat is older than its
liveness timeout but its files are still there: it may be paused, so do not
start another driver in the same directory), or when its `CnC` file is there
but unreadable.

## Health

The line under the status, and the `health` subcommand, give one verdict:

Check `ALARM` first, then `WARN`. A mark starts a local comparison. IPC is local
messaging. Zero headroom means the publisher reached its byte limit. `OK` covers
only the checks below. An unreadable driver may give no verdict.

| Verdict | When |
|---|---|
| `ALARM` | the heartbeat is older than the client liveness timeout (driver gone); the last read failed (on the screen: the `health` subcommand exits 2 with the reason and prints no verdict); or a watched counter rose between the last two reads |
| `WARN` | an IPC publisher has zero headroom with a subscriber behind, a recording already behind its stream has not moved at a second read at least 500 ms later (one that waits at a lost packet is not behind), a watched counter is non-zero since the driver started or since the mark, the driver's `CnC` version, Aeron version or number of system counters differs from the build, or part of a read failed |
| `OK` | none of these |

Watched counters, which stay at zero on a healthy driver: sender flow-control
limits (back-pressure events), unblocked publications and control commands,
client liveness timeouts, invalid packets, driver errors (system counter 15),
short sends, retransmit pool
overflow, images rejected, error frames received, the four proxy fail
counts, the conductor, sender and receiver cycle-time threshold counts, and an
archive's error count and cycle-time threshold count. When one is flagged, the
reasons also list the non-zero maximum cycle times (conductor, sender,
receiver, archive) and the archive recorder's maximum write time, after
everything else. An IPC publisher at its limit is the first warning.

On a desktop or a busy shared machine the `work cycle exceeded threshold count`
and `max cycle time` lines are normal: the driver's threads wait for a CPU like
any other program. They count from the driver's start, so `WARN` stays until it
restarts. On a host with CPUs kept for the driver they are a finding.
