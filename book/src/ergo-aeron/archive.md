# Archive tabs

`ergo-aeron` reads an Aeron Archive two ways, apart or together:

| Source | Flag | Tab and subcommands | What it touches |
|---|---|---|---|
| Online | `--control URI` (`--control-stream`, `--control-response`) | Recordings and Payload; `recordings`, `recording ID`, `replay ID` | a control session on the archive, read requests only, through an Aeron client on the attached driver (or the tool's own with `--embedded`); a replay also subscribes to what the archive sends back |
| Offline | `--archive-dir DIR` | Archive dir; `archive-dir ...` | the directory's files, opened read-only; the archive may be running or stopped |
| Counters | the attached driver | `recording-lag`, the Recordings tab's `lag` column, and the Recordings tab itself when the counters show an archive | the archive's driver's `cnc.dat`, as the other tabs read it |

The archive tabs appear only with their source. A missing driver does not
stop the Archive dir tab from opening, and a missing archive does not stop
the driver tabs. Nothing here writes: no archive action is in writer mode yet,
and every command below is in the read list that the write gate's test walks.

## An archive seen in the counters

In the terminal UI, without `--control`, the tool looks at the attached
driver's counters for an archive's own (type ids 100 to 113: recording
positions, error and cycle counters, control sessions). When there is one, the
top line says `archive N detected` and the Recordings tab appears with what the
counters hold and nothing else: recording id, archive, stream, session,
recording position, the stream's position and the lag. Only recordings being
written have a counter, so stopped ones are not listed. No client is added to
the driver.

`c` (or `F12`) opens the control session, on `aeron:ipc` and the
`--control-stream` id (10 by default): the counters are on this driver, so the
archive records through it. `c` again asks for another control channel, typed
and then `Enter` (`Esc` cancels). The tool never connects by itself. A session
that fails keeps the counter rows on screen and shows the reason.

With `--aeron-dir` and `--embedded` together the session goes through the
tool's own driver, which an `aeron:ipc` channel cannot reach, so `c` asks for
the channel at once. `--control` keeps its meaning: the session is opened at
start and the counters-only view is not used.

## Online: the control session

```sh
ergo-aeron --aeron-dir /dev/shm/aeron --control 'aeron:udp?endpoint=archive-host:8010' recordings
ergo-aeron --aeron-dir /dev/shm/aeron --control aeron:ipc recording 3
```

`recordings` lists what the archive's catalogue holds (`--channel TEXT
--stream N` filters, `--from` and `--count` page; at most 10000 per request)
with the same columns as the offline listing below. When `--count` (1000 by
default) leaves recordings out, a line on standard error says how many and
which id to give `--from` for the next page (`or more` when the request itself
was full). `recording ID` prints
one descriptor with its four positions: start, stop (`-` while recording),
recording position (`-` when not recording) and the highest position
recorded.

The session is not passive. Connecting adds an Aeron client to the driver it
goes through and a control session to the archive, whose responses come back
on a subscription addressed to this tool alone (`--control-response`, by
default `aeron:ipc` for an IPC control channel, else
`aeron:udp?endpoint=localhost:0`, Aeron's own default). The requests are the
listings, the position queries and, for a [payload](#payload-replaying-a-recording),
the replay; the java lane's tests read the archive's control stream while the
tool runs and fail on any other request.

That response subscription is the one subscription of the tool that does not
carry the viewer's guards (`reliable=false`, `tether=false`, the short
untethered timeouts, [Attached or embedded](modes.md)). The guards exist so
that a receiver joining a stream other receivers share cannot slow its
publisher. Nobody shares this stream: the archive sends the responses to this
session only, and a response lost to `reliable=false` would fail the very
request that asked for it. The tool says so on the channel (`tether=true`, and
`reliable=true` on UDP, unless `--control-response` already says): its own
driver in embedded mode defaults every subscription to the guards. A replay's
subscription says the same.

Which driver the client goes through:

| Given | The session goes through |
|---|---|
| `--aeron-dir` | that driver, which so gains a client |
| `--embedded` | the tool's own driver |
| both | the tool's own driver: the driver tabs and `recording-lag` still read `--aeron-dir`, which gains no client |

An `aeron:ipc` control channel exists only inside the archive's own driver,
so with `--embedded` it is refused before anything starts: name the driver
with `--aeron-dir` and leave `--embedded` out. Reach a remote archive
through `--embedded` and a UDP control channel, and give `--control-response
'aeron:udp?endpoint=THIS-HOST:0'` with an address of this host that the archive
can reach: the default response channel, `localhost:0`, would have the archive
send its responses to itself, and the connection would time out.

The Recordings tab does not list the archive on every refresh. Each listing
(at most 10000 recordings) is answered by the archive's conductor, which with
shared threading is also its recorder, so the tab lists everything once when it
opens and once a minute after that. Between those it asks only for the
recordings after the highest id it knows and, one request each, for the
recordings that have not stopped yet. It waits at least one second between
refreshes whatever `--interval` says. A recording deleted from the archive
stays in the tab for up to a minute. Past 10000 recordings the tab shows the
first 10000 and says so in its status line; `recordings --from ID` lists the
rest.

The tool sends no credentials, and has no way to be given any: an archive that
authenticates its clients refuses the session. A control channel with a
parameter that is not one of Aeron's own (where a credential might have been
typed) has that value shown as `***` in every message, and is never kept in
the history.

### Building without the control reader

The control reader is the cargo feature `archive`, on by default. It is the one
part of the crate that needs rusteron's archive client, whose build runs Aeron's
Gradle and so needs a JDK 17 or newer. Without it
(`--no-default-features --features cli,tui,static`) the crate builds with no JDK;
`recordings`, `recording` and the Recordings tab's `--control` then say `built
without the archive control reader` and exit 2 (the Recordings tab shows the
same line), and `replay` says the same. `archive-dir`, `recording-lag` and every driver tab work in both
builds.

## Payload: replaying a recording

```sh
ergo-aeron --control aeron:ipc replay 3 --schema schemas/
ergo-aeron --control aeron:ipc replay 3 --from 4096 --length 1048576 --format raw > part.bin
ergo-aeron --control aeron:ipc replay 3 --follow --format compact
```

`replay ID` asks the archive to send the recording back to the tool and prints
its messages as [`messages`](messages.md) prints a stream's: the same formats,
`--schema`, `--interpret` and `--converters`. Without `--follow` it prints
what the recording holds when it starts, and exits. With `--follow` it goes on
as the recording grows and exits when the recording stops. `--from POSITION`
must be where a frame starts (a position `replay` or `archive-dir dump` has
printed); `--length BYTES` stops after that much of the recording. A position
outside the recording, or one inside a frame, is refused with the reason
(exit status 2). So is a replay cut off: the driver closing the tool's client,
or the replay ending before the length asked or, with `--follow`, while the
recording goes on. Ctrl-C or SIGTERM ends `--follow` cleanly.

In the terminal UI, `w` (or `F4`) on a recording of the Recordings tab replays
it onto the Payload tab: from the start of the term that holds the byte 1 MiB
before the end (only a term's start is known to be a frame), then live while it
records. The tab has what the Messages tab has: the fuzzy filter (`/`), the
preview with its regular expression search (`Enter`, then `/`), the counts per
message type, `i` and `Space`. It keeps the newest 5000 messages, and the
filter searches those. `w` on another recording starts again.

A replay is a read: the archive reads its files and sends them, and no
recording changes. It does cost the archive that work. What it touches:

| What | How |
|---|---|
| Session | each replay opens its own client and control session, beside the listing's, and closes them when it ends |
| Where it is sent | the control response channel (`--control-response`), on stream 1163020033, to this tool alone |
| Loses nothing | the subscription asks for `tether=true`, and `reliable=true` on UDP, unless `--control-response` already says otherwise |
| Ids shown | the recording's stream and session, not the replay's |
| On an `aeron:ipc` or fixed-port channel | the tool picks the replay's session id (replacing any `session-id` given) and subscribes to it before asking, so it joins no other publication on that channel and stream and cannot hold one back |
| On a UDP channel with port 0 | the tool's driver picks a port of its own, and the replay is asked for there |
| A slow reader | slows the replay, which loses nothing (a live stream's tap drops instead) |
| Its end | the archive ends it: at the length asked, when the recording stops, or when the tool's subscription closes. The tool sends no stop request |

A `control-mode=response` channel is not supported for a replay. A remote
archive needs `--control-response` with an address it can reach, as the
listings do.

## Recording lag

Each active recording has a recording position counter in the driver the
archive records through. `recording-lag` reads those counters with the
stream's own position on the same driver (its publisher's position, or for
a stream received from another host its receiver's high-water mark), so it
needs no archive session at all:

```text
{{#include ../../../aeron-tools/tests/book/recording-lag.txt}}
```

`lag` is the stream's position minus the recording's, never below 0; `-`
when this driver neither publishes nor receives the stream. The Recordings
tab shows the same as its `rec pos` and `lag` columns when the attached driver
is the archive's. Two archives recording through one driver can each have a
recording 3, so the counter's label names its `archive`, and the tab and
`recording ID` match on the archive and the recording together.

The recording is matched to its stream by the channel in the counter's label
(`rec-pos: <recording id> <session id> <stream id> <channel> - archiveId=<n>`),
not by the session id and the stream id alone: two publications can share
those on different channels, and each recording keeps its own numbers. A long
channel is cut short by the counter's label buffer, so a label that names the
start of one is matched on that; when it could name more than one of the
driver's streams, the lag is `-` and the recording's detail says why.

## Offline: the archive directory

`archive-dir` with no action prints the catalogue header, the mark file and
every entry:

```text
{{#include ../../../aeron-tools/tests/book/archive-dir.txt}}
```

The actions are `ArchiveTool`'s read commands:

| `archive-dir ...` | `ArchiveTool` | Prints |
|---|---|---|
| `describe [ID]` | `describe [ID]` | the VALID entries, or entry ID in any state |
| `describe-all` | `describe-all` | every entry with its state |
| `count-entries` | `count-entries` | how many entries are VALID |
| `capacity` | the capacity line of `describe` | the catalogue's length in bytes |
| `pid` | `pid` | the archive's pid, from its mark file |
| `errors` | `errors` | the archive's own error log (`ergo-aeron errors --aeron-dir` reads the driver's) |
| `dump [--limit N] [--dump BYTES]` | `dump [N]` | each entry, then each VALID recording's frames from its segment files |
| `verify [ID] [-a]` | `verify [ID] [-a]` | the same checks, reporting only |
| `segments` | | each segment file, its length and the bytes allocated to it |
| `disk [--between MS]` | | disk use and time until full (below) |

`--format json` prints one object per entry or frame. `dump` prints frames
as they are read; payloads are hex, cut at `--dump` bytes (65536 by default):

```text
{{#include ../../../aeron-tools/tests/book/archive-dump.txt}}
```

Java's reader stops at an empty frame without a word. When that is before the
recording's stop position, `dump` says where the data ends and exits 2.

`verify` runs the checks `ArchiveTool verify` runs (positions aligned and in
order, the last segment file's frames, every segment file's with `-a`) and
prints its lines, but marks no entry and truncates no file. Where Java's
`verify` would change something, the line says so; exit status 1 when an
entry would be marked INVALID:

```text
{{#include ../../../aeron-tools/tests/book/archive-verify.txt}}
```

A last fragment that straddles a page boundary with no data after it is not an
error: Java asks whether to truncate the file and prints OK either way, so the
line is OK with a note. A segment file that was skipped (a link, a FIFO, a name
Aeron does not write) is named on standard error.

`verify -checksum` is not offered: it needs a Java checksum class.

### Differences from `ArchiveTool`, on purpose

| | `ArchiveTool` | `ergo-aeron archive-dir` |
|---|---|---|
| Opening | maps the catalogue (`describe ID` read-write), the mark file and segment files | opens each file read-only with no-follow and non-blocking flags and reads by offset; a symbolic link, FIFO or directory named like an archive file is refused (segment files: skipped with a note) |
| A damaged file | an exception, or a `SIGBUS` on a file that shrank | one line naming the file and the length that does not fit, exit status 2; output up to it stands |
| `errors` | the archive's log, then the driver's at the mark file's `aeronDirectory` | the archive's log only: that path is read from the file, so it is not followed |
| `verify` | marks entries INVALID or VALID, rewrites stop positions, asks to truncate a torn last fragment | changes nothing and says what Java would change |
| Mark file link | follows `archive-mark.lnk` | follows it too, and says so in the `mark file` row |

The directory named on the command line may itself be a symbolic link (an
operator's own argument, as Kubernetes mounts often are); the files in it are
read only where they are.

## Disk use and time until full

`archive-dir disk` reads the directory twice, `--between` milliseconds apart
(1000 by default), and prints one row for the volume (free bytes, size,
bytes allocated to segment files, their growth per second, free bytes over
that growth as the time until full), one per stream and one per recording.
Bytes on disk are the blocks allocated: Aeron sets each segment file to its
full length up front, and the file system allocates it as it is written. The
Archive dir tab's status line shows the same for the volume on each read. A
preview of what a purge, truncate or detach would free comes with writer
mode.

The offline source needs only the archive's volume, and works on it mounted
read-only: the tests run every `archive-dir` command on a copy whose files
are mode 0444 in a directory of mode 0555, and check that no byte and no
modification time changed.
