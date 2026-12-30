# Archive tabs

Use counters for progress without a client, offline files for stored data and
online control for a live query or replay. `DIR` is a local path and `ID` a
recording number. The control URI names the request channel. `--control-stream`
selects its stream and `--control-response` the return channel.

| Source | Flag | Tab and subcommands | What it touches |
|---|---|---|---|
| Online | `--control URI` (`--control-stream`, `--control-response`) | Recordings and Payload, `recordings`, `recording ID`, `replay ID` | a control session through an Aeron client on the attached driver or the tool's own with `--embedded`. Listing and position queries read metadata. Replay adds a subscription and can cancel its own replay session |
| Offline | `--archive-dir DIR` | Archive dir; `archive-dir ...` | the directory's files, opened read-only; the archive may be running or stopped |
| Counters | the attached driver | `recording-lag`, the Recordings tab's `lag` column, and the Recordings tab itself when the counters show an archive | the archive's driver's `cnc.dat`, as the other tabs read it |

The archive tabs appear only with their source. A missing driver does not
stop the Archive dir tab from opening, and a missing archive does not stop
the driver tabs. The control requests leave the archive's catalogue and
recordings intact.

## An archive seen in the counters

In the terminal UI, without `--control`, the tool looks at the attached
driver's counters for an archive's own (type ids 100 to 113: recording
positions, error and cycle counters, control sessions). When there is one, the
top line says `archive N detected` and the Recordings tab appears with what the
counters hold and nothing else: recording id, archive, stream, session,
recording position, the stream's position and the lag. Rows are the sampled
counters: a recording being written has one, and a stopped recording can still
show while its counter remains, so the tab is not a full list of recordings. No
client is added to the driver.

`c` (or `F12`) asks before it connects (mode PASSIVE until you confirm), because connecting attaches a client
to the live driver and the archive: the prompt says so and holds the control
channel, `aeron:ipc` at first (the counters are on this driver, so the archive
records through it), on the `--control-stream` id (10 by default). `Enter`
connects, `Esc` cancels, and typing first changes the channel; `c` again asks
for another one once detached. The tool never connects by itself. A session
that fails keeps the counter rows on screen and shows the reason; `Enter` on an
empty channel then detaches it.

From a confirmed session, or a start with `--control`, the top line says
`CLIENT: <state> <channel> as an Aeron client` beside `[READ ONLY]`, in place of
`PASSIVE: files only, no Aeron client`. The channel is the one the session is
really on (the one `--control` gave, or the one you confirmed), and the state is
`connecting to` until the archive has answered, `connected to` after that, and
`cannot connect to ... trying again` while the session fails (each try makes a
client on the live driver). On a narrow terminal the mark is short, so the driver's pid and heartbeat stay
on the line: `CLIENT <channel>` when connected, `CLIENT connecting <channel>`,
`CLIENT retrying <channel>` while the session fails, and `CLIENT detaching` while
a detached client's readers end (a channel over 24 characters is cut to 22 and
`..`).

`c` while it is connecting or up asks `Detach the Aeron client?`, naming the
channel. So does a failing session of a `--control` run, which has no archive in
the counters to ask another channel of. A failing session that was confirmed
here asks for another channel instead, and `Enter` on an empty channel detaches
it. `Enter` closes the control session and any replay through it, without
holding the screen (the Archive dir tab keeps reading its files). `Esc` keeps
the client.

A reader that was still connecting sees the stop only once its wait for the
driver is over, so the top line says `CLIENT: detaching from <channel>` until
every reader has ended and only then PASSIVE. `c` asks nothing in between, and
no replay is started from a client that was closed. Quitting while readers are
still ending waits for them at most 2 s. After that `c` asks for a channel
again, for a `--control` run starting with the one it was given. With
`--embedded`, the top line carries both marks, `EMBEDDED: ... + CLIENT: ...`,
and detaching leaves EMBEDDED alone. The command line prints
`CLIENT: attaching a client to ...` on standard error before it connects.

When you detach, the reader may still be waiting for the driver, opening a
session or finishing a request. The waits describe the code. They cannot bound
how soon the thread will run.

| A reader that is | Ends |
|---|---|
| waiting for the driver to answer (up to 10 s, and it cannot be interrupted) | with no client made yet, so nothing is left on the driver when the process ends first |
| connecting its session | checks for a stop between connection polls, with a 1 ms sleep between attempts |
| inside a request on an open session | when the request returns. If the process ends first, the archive times that session out |

A reader connecting its session also looks at the driver's header every 100 ms,
and gives its client up (so `cnc.dat` and the logbuffers are unmapped) when the
driver has stopped.

During connection the reader checks the command and control file (`cnc.dat`)
every 100 milliseconds (ms). A change of process id (pid) or start time means
replacement. A crash can leave the heartbeat looking current. The last column
separates live checks from simulated cases.

| The driver | Seen | Tested with |
|---|---|---|
| deletes its directory when it closes (`cnc.dat` gone) | within about 100 ms | a live driver, with the rest of the driver left alone |
| is replaced by another (a different pid or start time in the header) | within about 100 ms | a live driver, with the rest of the driver left alone |
| closes and leaves its directory (heartbeat cleared) | the same way | unit tests only. The client's own failure arrives in the same 100 ms, so a live test cannot tell the two apart |
| is killed or crashes, and clears nothing | once its heartbeat is older than its liveness timeout (10 s by default) | see below |

With that default timeout the look can fire only at the very end of the 10 s
connect wait, if at all, so a client made on a killed driver holds its files for
that wait and the next attempt is refused up front. The mid-wait look matters
where the liveness timeout is shorter than the wait that is left. That path has
unit tests only, and no test kills a driver mid-connect.

Before it makes a client, the reader looks once and makes none on a driver whose
header says it closed or whose heartbeat is older than the liveness timeout
(tested against a live driver's frozen copy). A header with no heartbeat yet is
a driver that is starting, but only for the liveness timeout after its start
time. An older one, or one whose heartbeat goes back to 0 after the client saw
it beat, is a stopped driver. The header read before the client is made is
compared with the one read as soon as it started, so a driver that changed in
between is found at once. Without these looks a client made just before the
driver stopped kept the stopped driver's files for the rest of its 10 s connect
wait.

The heartbeat is read with one 8-byte `pread`, which the kernel copies and
nothing makes atomic against the driver's store. A torn value can end one
connect early (the feed retries) or delay the finding by one 100 ms look.

With `--aeron-dir` and `--embedded` together the session goes through the
tool's own driver, which an `aeron:ipc` channel cannot reach, so the prompt
starts at `aeron:`. `--control` keeps its meaning: the session is opened at
start and the counters-only view is not used.

## Online: the control session

> **Get permission first.** `recordings`, `recording` and `replay` attach an
> Aeron client to the live driver and archive. Run them only on a system you
> own or have been told you may touch. To try them, use a fresh, disposable
> directory for a fixture driver or an archive of your own (the example driver
> deletes the directory it is given, so never name an existing one).

```sh
ergo-aeron-tools --aeron-dir /dev/shm/aeron --control 'aeron:udp?endpoint=archive-host:8010' recordings
ergo-aeron-tools --aeron-dir /dev/shm/aeron --control aeron:ipc recording 3
```

`recordings` lists what the archive's catalogue holds (`--channel TEXT
--stream N` filters, `--from` and `--count` page; at most 10000 per request)
with the same columns as the offline listing below. When `--count` (1000 by
default) leaves recordings out, a line on standard error says so and which id to
give `--from` for the next page. The archive is asked for one recording more
than is shown, not for all it holds. `recording ID` prints
one descriptor with its four positions: start, stop (`-` while recording),
recording position (`-` when not recording) and the highest position
recorded.

The session is not passive. Connecting adds an Aeron client to the driver it
goes through and a control session to the archive, whose responses come back
on a subscription addressed to this tool alone (`--control-response`, by
default `aeron:ipc` for an IPC control channel, else
`aeron:udp?endpoint=localhost:0`, Aeron's own default). The requests are the
listings, the position queries and, for a [payload](#payload-replaying-a-recording),
the replay and a best-effort stop of that same replay when cancelled. The
Java tests inspect the control requests and verify that the archive files
stay intact.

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

Use `--aeron-dir` for the archive's own driver with local IPC. Use `--embedded`
for a separate driver with network (UDP) control. With both flags, statistics
and the control session use different drivers.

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
recordings that have not stopped yet: each such recording is asked about at
most every 5 seconds, and at most 16 of them in any refresh, the longest
unasked first. It waits at least one second between refreshes whatever
`--interval` says. A recording deleted from the archive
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
part of the crate that needs `ergo-aeron`'s archive client. Without it
(`--no-default-features --features cli,tui`),
`recordings`, `recording` and the Recordings tab's `--control` then say `built
without the archive control reader` and exit 2 (the Recordings tab shows the
same line), and `replay` says the same. `archive-dir`, `recording-lag` and every driver tab work in both
builds.

## Payload: replaying a recording

> **Get permission first.** `replay` makes the archive read its storage and
> publish a stream to the tool. Use a fresh, disposable fixture directory or
> your own archive, never one that is in use without its owner's say.

```sh
ergo-aeron-tools --control aeron:ipc replay 3 --schema schemas/
ergo-aeron-tools --control aeron:ipc replay 3 --from 4096 --length 1048576 --format raw > part.bin
ergo-aeron-tools --control aeron:ipc replay 3 --follow --format compact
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
records. When that term would put more than 4 MiB between its start and the
end, a recording that is still active starts at the end and shows what is
recorded next, and a stopped one shows the first 4 MiB from the term's start; a
replay whose screen takes nothing for 30 seconds is given up, and the status
line says so. The tab has what the Messages tab has: the list filter (`/`), the
preview with its regular expression search (`Enter`, then `/`), the counts per
message type, `i` and `Space`. It keeps what the Messages tab keeps (the
newest 5000 messages, in at most 3 MiB), and the filter searches those. `w` on another recording starts again.

A replay is a read: the archive reads its files and sends them, and no
recording changes. It does cost the archive that work. What it touches:

Choose local IPC on the archive's driver, a fixed UDP port for a known endpoint
or port 0 for automatic allocation. A tethered subscription can hold the sender
back. Reliable UDP requests missing data. Neither guarantees completion if the
reader stalls.

| What | How |
|---|---|
| Session | each replay opens its own client and control session, beside the listing's, and closes them when it ends |
| Where it is sent | the control response channel (`--control-response`), on stream 1163020033, to this tool alone |
| Delivery settings | the subscription asks for `tether=true`, and `reliable=true` on UDP, unless `--control-response` already says otherwise |
| Ids shown | the recording's stream and session, not the replay's |
| On an `aeron:ipc` or fixed-port channel | the tool picks the replay's session id (replacing any `session-id` given) and subscribes to it before asking, so it joins no other publication on that channel and stream and cannot hold one back |
| On a UDP channel with port 0 | the tool's driver picks a port of its own, and the replay is asked for there |
| A slow reader | slows the replay while it drains the queue. A full queue left stalled for 30 seconds ends the replay in the CLI and TUI |
| Its end | the archive ends a completed replay. If the tool cancels an unfinished replay, it offers a bounded stop using the full ID returned by the archive, then closes its subscription and client |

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

Snapshot diagnostics go to stderr. When the sample is partial, the command
prints the lag rows it could compute and exits 2. Rows come from the counters
the driver holds when it is read: with no archive on the driver it prints no
row (a table still prints its header) and exits 0, and a stopped recording may
or may not still have one. For a null `lag`, check the row's `note` and its
stream ([how to read that](../debugging.md#is-the-archive-recording)).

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

Use `archive-dir` to read files. The middle column names the Java equivalent
where one exists. Brackets mark optional arguments. `ID` selects a recording.
`N` limits frames and `BYTES` limits payload per frame. `-a` checks all
segments. `MS` is the disk sampling interval in milliseconds. A pid identifies a
process.

| `archive-dir ...` | `ArchiveTool` | Prints |
|---|---|---|
| `describe [ID]` | `describe [ID]` | the VALID entries, or entry ID in any state |
| `describe-all` | `describe-all` | every entry with its state |
| `count-entries` | `count-entries` | how many entries are VALID |
| `capacity` | the capacity line of `describe` | the catalogue's length in bytes |
| `pid` | `pid` | the archive's pid, from its mark file |
| `errors` | `errors` | the archive's own error log (`ergo-aeron-tools errors --aeron-dir` reads the driver's) |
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

If a write to stdout fails because the reader closed the pipe during
verification, the scan stops and exits 0 without a pipe diagnostic. A scan that
had finished writing keeps its own status.

A last fragment that straddles a page boundary with no data after it is not an
error: Java asks whether to truncate the file and prints OK either way, so the
line is OK with a note. A segment file that was skipped (a link, a FIFO, a name
Aeron does not write) is named on standard error.

`verify -checksum` is not offered: it needs a Java checksum class.

### Differences from `ArchiveTool`, on purpose

Use the right column for read-only inspection. Java's `verify` can change the
catalogue. A mark file identifies the archive. `SIGBUS` can stop a process when
a mapped file shrinks.

| Operation or condition | `ArchiveTool` | `ergo-aeron-tools archive-dir` |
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
Archive dir tab's status line shows the same for the volume on each read. The
command reads every segment file and catalogue entry. A segment file of a
recording the catalogue has no entry for is `segments of no entry`. Only when
its memory runs out does it print what it has, say partial data on stderr and
exit 2, and segment files it had not matched by then are `segments not
checked: scan limit`. The tab, which bounds each refresh, says the same when
its scan stops early. A
preview of what a purge, truncate or detach would free comes with writer
mode.

The offline source needs only the archive's volume, and works on it mounted
read-only: the tests run every `archive-dir` command on a copy whose files
are mode 0444 in a directory of mode 0555, and check that no byte and no
modification time changed.
