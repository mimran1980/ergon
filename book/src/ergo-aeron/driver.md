# Driver tabs and Aeron's own tools

Each driver tab stands in for one of the tools that ship with Aeron 1.54.3,
reading the same files, so it works wherever those tools do; Messages has no
Aeron counterpart ([Live messages](messages.md)):

{{#include ../../../aeron-tools/tests/book/parity.md}}

Two commands are not tabs: the log inspector, and the one action that
writes, both from tables in the code:

{{#include ../../../aeron-tools/tests/book/tools.md}}

All of them read `cnc.dat` in the driver's directory (and `loss-report.dat`
for Loss) by offset, never mapped: a file that is cut short, replaced or
overwritten while it is read ends that read with an error the tool reports
(`the file changed while it was read`), never with a signal. Messages and
`log` also read the stream's log file the same way, and refuse a log that is
a symbolic link. `cnc.dat` and `loss-report.dat` are refused too when they are
a symbolic link or anything but a regular file (a FIFO is not waited for). The error log and the loss report are read up to 16 MiB each
and the tool says when it left the rest out. No client is started (in embedded mode only the tool's own driver gets
one, [Attached or embedded](modes.md)), and nothing is written to a driver
unless the tool is given `--write` and `driver terminate` is confirmed
([below](#terminate)).

Aeron's C reader trusts the lengths a file carries, and a wrong one crashes
it, so `ergo-aeron` checks them first. A counter label that does not fit its
record, a counter value that does not fit the values buffer, or a to-driver
buffer Aeron cannot read a heartbeat from, refuses the read (exit status 2,
`cannot read the Aeron driver at ...: ...`); that is not "driver gone". A
driver that closed cleanly leaves its directory with the
heartbeat cleared, which is `ALARM` (driver gone). A
damaged error log or loss report is left out and named in the read's notes,
which turn the health line to `WARN`. A label that is not UTF-8 is shown with
the bad bytes replaced by `U+FFFD`, and warns the same way.

## Counters

One row per allocated counter: id, type id, value, change per second since the
previous read, change since the mark, and label. Counters are running totals,
so the rate and the mark are what show a test's effect. `Enter` on a row
explains the counter and links it to its owner, stream, recording and
siblings ([What each counter means](counters.md)).

## Streams

One row per stream, keyed as `BacklogStat` keys it: session and stream id, on
IPC or on the network. The publisher's channel is shown; subscribers may have
written the same channel differently (`aeron:ipc` against
`aeron:ipc?term-length=65536`) and still count on the same row.

| Column | From |
|---|---|
| `pub pos`, `pub limit` | the publisher's position and limit: it cannot publish past the limit |
| `snd pos`, `snd limit` | a network publication's sender position and flow-control limit |
| `rcv hwm`, `rcv pos` | a network image's receiver high-water mark and position |
| `subscribers (id@pos)` | every subscriber on this driver: registration id and position |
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

## Log inspector

`ergo-aeron log --stream N` reads the stream's log file (a publication's,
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
`--ascii` prints it as text, every control character as `?`. Frames print one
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

What each write action changes, from the code's action table:

{{#include ../../../aeron-tools/tests/book/writes.md}}

`ergo-aeron driver terminate` asks the driver to stop, as `DriverTool
terminate` does: it writes a terminate command into the driver's to-driver
buffer, so it needs `cnc.dat` writable. It is refused, with exit status 2 and
nothing sent, unless it is given both `--write` and `--confirm PID@START_MS`,
the driver's pid and its start time in milliseconds from the `CnC` file, both
as `ergo-aeron driver --format json` shows them (or `--dry-run`, below). The start time is there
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
nothing is ever sent or logged, whatever else is on the command line.
`--write` without `--confirm` prints the same on standard error and exits 2.
It is the tool's own prediction from its read: the driver decides.

With `--embedded`, nothing is written to the tool's own driver: `driver
terminate` is refused, and the terminal UI offers no action, unless
`--aeron-dir` names another driver's directory.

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
`Ctrl-C` does. Quitting (or, with `--embedded`, a signal) before the request is
sent sends nothing and logs `cancelled before sending; nothing was sent`; after
it, it stops the wait, logs it as unconfirmed and prints the line. Without
`--embedded` a signal ends the process at once, so a log can be left with an
intent line and no result line.

One narrow race stays. After that last check, Aeron's own
`request_driver_termination` opens `cnc.dat` again by path to write the
command, and the tool cannot hand it the file it already checked (comparing
the file's device and inode before the write would not help: the swap can come
after the last look). If the driver exits and another starts in the same
directory in those microseconds, the new one receives the request. It still
needs an allowing termination validator to act on it. In a script: use the
`--confirm` token of this run (never a fixed one), keep the directory
dedicated to one driver (no supervisor restarting a driver there while the
request is in flight), and check afterwards, with `ergo-aeron driver`, that it
is the driver you meant that stopped and no other runs.

The driver decides. Aeron's default termination validator denies every
request. The C driver `aeronmd` started with
`AERON_DRIVER_TERMINATION_VALIDATOR=allow` runs its termination hook, which
stops it; a driver embedded in an application stops only if that
application's hook does. `ergo-aeron` waits up to `--wait MS` (default 5000) and says which
happened: exit 0 only once the driver has stopped (its `cnc.dat` gone, its
heartbeat cleared by a clean close, or another driver started there); exit 1
when it still runs, when it does not answer (its heartbeat is older than its
liveness timeout but its files are still there: it may be paused, so do not
start another driver in the same directory), or when its `CnC` file is there
but unreadable.

## Health

The line under the status, and the `health` subcommand, give one verdict:

| Verdict | When |
|---|---|
| `ALARM` | the heartbeat is older than the client liveness timeout (driver gone); the last read failed (on the screen: the `health` subcommand exits 2 with the reason and prints no verdict); or a watched counter rose between the last two reads |
| `WARN` | a watched counter is non-zero since the driver started or since the mark; the driver's `CnC` version, Aeron version or number of system counters differs from the Aeron this tool was built with, so labels may not match; or part of a read failed |
| `OK` | none of these |

Watched counters, which stay at zero on a healthy driver: sender flow-control
limits (back-pressure events), unblocked publications and control commands,
client liveness timeouts, invalid packets, short sends, retransmit pool
overflow, images rejected, error frames received, the three proxy fail
counts, the conductor, sender and receiver cycle-time threshold counts, and an
archive's error count and cycle-time threshold count. When one is flagged, the
reasons also list the non-zero maximum cycle times (conductor, sender,
receiver, archive) and the archive recorder's maximum write time.
