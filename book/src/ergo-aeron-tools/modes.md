# Attached or embedded

`ergo-aeron-tools` reaches a driver in one of two ways. Attached mode is the
default and the only passive one.

| What to compare | Attached (default) | Embedded (`--embedded`) |
|---|---|---|
| What it is | reads an existing driver's files; no Aeron client, no subscription | starts a media driver of the tool's own, in a new directory, plus a client on it |
| Streams it shows | every stream that driver carries, picked from the Streams tab | a stream you name by channel URI and stream id, joined as a receiver: multi-destination, multicast, or a unicast one sent to this host (its publisher then has this tool as its only receiver, so the tool paces it: read such a stream attached if that matters) |
| Stats tabs | that driver | the tool's own driver (`own driver` on the top line), unless `--aeron-dir` names another |
| Effect on publishers | none ([why](passive-tap.md)) | it is a real receiver; see the guards below |
| Good for | the host or pod where the driver runs | a machine with no driver on the stream's network |

`ergo-aeron-tools` is the installed binary ([Install](overview.md#install)).

## Embedded mode

Embedded mode never starts by itself: with no live driver, attached mode
says so and names `--embedded`. Join a stream with:

```sh
ergo-aeron-tools --embedded messages --stream 2002 --follow \
    --channel 'aeron:udp?endpoint=192.0.2.10:40456|control=192.0.2.1:40457' \
    --schema sbe/tests/fixtures/schemas/car.xml
```

or open the screen on it with `ergo-aeron-tools --embedded --channel URI --stream N`.
Standard error names the driver's directory and starts `EMBEDDED:`; the
screen keeps `EMBEDDED: own driver, can slow a publisher` on its top line. A receiver has nothing
retained, so `messages --channel` needs `--follow`. The subscription is
polled on a thread of its own into a bounded queue: a slow or stalled pipe
loses messages (`dropped N messages` on standard error), never the
subscription's pace. When the queue is full it is the newest batch that is
dropped, not the oldest.

Both at once is allowed: with `--aeron-dir DIR --embedded` the stats tabs
read `DIR` passively (the top line names it, not `own driver`) while
channels are joined through the tool's own driver.

The driver's directory is new for each run: `--embedded-dir DIR`, which
must not exist (its parent must), or by default a fresh one beside Aeron's
default directory. It is created here and nowhere else:

- a directory that exists is refused, empty or not, and left as it is; one
  that holds a live driver is refused saying so;
- the directory and the driver's settings are set explicitly, so no
  `AERON_DIR` or `AERON_DIR_DELETE_ON_START` in the environment can aim it at
  another driver;
- normal exit removes the directory after its driver closes. Failed startup
  and forced signal shutdown remove it when the reservation or this
  process's driver instance still identifies the directory. A run still
  going 5 seconds after a signal checks this ownership as it is ended.
  A process killed with SIGKILL (an out-of-memory kill, say) leaves it
  behind; the next run that names its own directory removes it, and says so.
  It removes only one it named itself, owned by the same user, more than a
  minute old, whose `owner-pid-namespace` file names the PID namespace of the
  process that sweeps (a directory with no such file, or another namespace's,
  stays: a process id means the same process only inside one namespace),
  whose process is gone and whose driver has no heartbeat. On Linux a stamp
  of `none` (no `/proc`) is no proof, so then only the heartbeat guards the
  directory. The stamp does not name the host: a directory on a network file
  system several hosts share is guarded by the heartbeat alone, so give each
  host its own base. A directory under `--embedded-dir` is never swept;
- startup checks that the filesystem can hold the configured driver files
  plus a 64 MiB reserve. A stream joined later
  takes up to three of its publisher's terms more (the publisher chooses the
  term, from 64 KiB to 1 GiB), so a running viewer ends the stream, saying why,
  when less than 32 MiB plus three terms for each active image is free.
  The viewer ends the stream if it sees more than 16 active images or cannot
  measure free space. It samples term lengths at lag checks and checks free
  space when the aggregate changes or once a second. Aeron can allocate a new
  image before the viewer sees it at its next lag check.

The driver runs in shared threading mode with the sleeping idle strategy
(1 ms), so it sleeps when idle and needs no CPU of its own; its own logs use
64 KiB sparse terms. Other `AERON_*` settings (a network interface, socket
buffers) come from the environment as usual, except the ones that decide how
the viewer talks to the publisher or how long a stalled stream stays silent:
the receiver group tag and group consideration, the reliable, tether and
rejoin defaults, the status message, image liveness and untethered timeouts
are set by the tool over the environment, and an
`AERON_CONGESTIONCONTROL_SUPPLIER` other than Aeron's `default` or `static`
refuses the start (cubic congestion control sends round-trip probes to the
publisher).

In Kubernetes the directory lives in the pod, not on the node: give it a
writable memory-backed `emptyDir` (`--embedded-dir` under it), and make sure
the pod can reach the stream over the network (the pod network or
`hostNetwork`, and the UDP port of its own endpoint). The tool's own driver
belongs to the pod that runs it; it reads the pod's media driver only if told
(`--aeron-dir`, attached).

## The guards

Every viewer subscription gets these options, whatever the typed URI says:

These settings apply to the embedded receiver. A URI describes the channel. A
NAK asks for a missing packet. The receive window is a byte allowance. `ms`
means milliseconds and `s` seconds. Use `--session` to select one session. Use
attached mode if the publisher must never wait for the viewer.

| Option | What it does for the viewer |
|---|---|
| `reliable=false` | a gap is filled locally and its bytes are counted as `skipped`; no NAK asks the publisher to resend |
| `tether=false` | stated plainly; it does not make its driver drop a lagging viewer (see below) |
| `untethered-window-limit-timeout=500ms`, `untethered-resting-timeout=1s` | the same: they never act on the viewer (Aeron's defaults are 5 s and 10 s) |
| `group=false` | stated plainly; with `reliable=false` it changes nothing on the wire |
| no `gtag`, no group tag on its driver, `rejoin` left at its default | never a member of a tagged flow-control group, even with `AERON_RECEIVER_GROUP_TAG` in the environment |
| no `cc` | no cubic congestion control, which would send round-trip probes to the publisher |
| no `rcv-wnd` | the receiver window is the driver's 128 KiB (at most half the term), the one the viewer's own leave is a share of |
| `session-id`, with `--session S` | one publisher instead of every one on the stream |

There is no driver backstop. Aeron's untether (`tether=false` and the
untethered timeouts) measures a subscriber's lag against the furthest
subscriber of the same image, and the viewer is the only one on its driver,
so its driver never drops it. The viewer's own leave is the only guard, and
it leaves the stream when:

- it is behind what its driver has ready to read by more than half the
  stream's receiver window (the driver's 128 KiB, never more than half the
  term, so 64 KiB on terms of 256 KiB and up) on three checks in a row, 10 ms
  apart: a viewer a busy machine kept off the CPU for a moment catches up on
  its next reads and stays;
- it is past three quarters of the window, which it leaves on the first
  check;
- its driver counts frames dropped beyond its accept limit (the system
  counter `Flow control over runs`) since the viewer last joined. A receiver takes a frame only up to its
  last status message plus half the term; past that it drops every frame,
  heartbeats too, and the stream stays silent until the image times out
  (10 s) while the viewer's lag reads 0, so the counter is the only sign.
  The status message trails the viewer's reads, so a burst arriving just
  after the viewer catches up can be dropped: it then leaves and rejoins,
  even if it was inside its lag bound.

It leaves without reading the backlog, says why (on standard error, and on
the Messages tab's status line), and rejoins at the live position 1 s later.
Each further leave doubles that wait, up to 32 s, because every join holds a
publisher that waits for this receiver until the viewer leaves again; a
viewer that stayed joined for 30 s starts again at 1 s.

That is the effect to plan for: joined, the viewer is a receiver with a
window of at most 128 KiB. A publisher whose only receiver it is, or one set
to `fc=min` (which a URI typed here does not show), goes no faster than it
reads, and stops for as long as it is stalled before it can leave. While it is away its only receiver is gone.
Standard error and the Messages tab say so.

If its driver is still closing the endpoint it left and says to retry,
it tries again 100 ms later, at most 20 times; after that the error, with the
driver's words, ends the stream.

A gap from loss is not lag, so the viewer does not leave for it. Its driver
fills the gap with padding, and the viewer adds the bytes its driver's loss
report records to `skipped` (`lost: skipped N bytes ...` on standard error,
`skipped` on the Messages tab's status line). That covers a datagram lost in
the network and one the kernel dropped because the viewer's socket buffer was
full, which a stall of its driver's thread of about ten milliseconds can
cause. Known limitation: over UDP the embedded viewer can lose data at a term
end.

A fatal error from Aeron's client (the driver went away, or the
process was suspended for longer than the driver timeout) ends the stream the
same way, through the next read, so the directory is removed and the terminal
restored; Aeron's own handler would have exited the process. So does a
failure of the client's own conductor (an image that cannot be mapped, say),
and a UDP receive channel whose status is errored (checked every 10 ms;
Aeron's C driver never sets it, the Java driver does). A join the driver
refuses (an invalid channel, no storage space) is the error of the join
itself, before any stream. Other client errors (a full buffer to
the driver, say) are counted and do not end it. The
count of dropped frames is one counter for the whole driver, so there is one
viewer per embedded driver: a second is refused with a clear error.

```text
{{#include ../../../aeron-tools/tests/book/viewer-channel.txt}}
```

Under Aeron's default flow control for multi-destination and multicast
streams (`max`) the sender follows its fastest receiver: the viewer cannot
hold a publisher that has a faster receiver, but **a viewer that is the only
receiver of the stream paces it**. When it leaves, the publisher runs up to its
last limit, waits there, and is no longer connected after the publication
connection timeout (5 s by default). With another receiver the stream goes on
at that receiver's pace. The viewer cannot see how many receivers a publisher has, so this is not detected; join such a
stream attached (passive) when the publisher must not wait. Under tagged
flow control only receivers with the group's tag count, so the viewer
cannot hold such a publisher (it sends no tag, even with
`AERON_RECEIVER_GROUP_TAG` in the environment). **Do not join a stream whose publisher uses
`fc=min`**: then every receiver counts, and one that leaves is still counted
until the strategy's receiver timeout (5 s by default). The viewer cannot see
the publisher's setting, so a typed URI with `fc=min` is refused and the
screen shows `EMBEDDED` throughout; a `fc=min` publisher the URI does not
mention is not detected.

An IPC stream and a spy belong to the driver they run on, so they are
refused here: read them attached, which is passive.

## Safe mode

Safe mode keeps `ergo-aeron-tools` to reading. It refuses, by what the call does and
whatever else is given:

| Blocked command, option or key | Effect safe mode prevents |
|---|---|
| `driver terminate` and `--write` | writes to the driver |
| `--embedded` | starts a driver and joins streams as a real receiver |
| `--control`, `recordings`, `recording`, `replay` and `c` / `F12` | attaches an Aeron client to the live driver and archive |
| `k8s` | runs a command inside another pod |

Reads stay on, `messages`, `log` and `recording-lag` included: they read files
and counters and attach nothing ([why](passive-tap.md)). A refusal exits with status 2 and says that
safe mode is on, why, and how to override it.

It is on when any of these holds, and nothing in the tool turns it off:

The mark shows why reads are restricted. Use `--safe` for one run or the
environment for repeated runs. `REASON` is your text and `NODE_NAME` identifies
the node. A production match suffices even without the flag.

| Trigger | Mark |
|---|---|
| `--safe` | `[SAFE]` |
| `ERGO_AERON_SAFE` set to anything but empty or `0` (`false` and `no` count as on) | `[SAFE]` |
| `ERGO_AERON_PROD=REASON` (non-empty) | `[PROD SAFE: REASON]` |
| the host name or `NODE_NAME` holds one of `ERGO_AERON_PROD_PATTERNS` | `[PROD SAFE: host name matched 'prod']` |

`ERGO_AERON_PROD_PATTERNS` is a list of case-insensitive parts of a name,
separated by commas or lines, matched as substrings: `prod` also matches `preprod` and
`product-feed`, so name a test machine so that no pattern is part of its name.
Unset, it is `prod`; set but empty, names are not matched; set to text that is
not valid UTF-8 (or a `NODE_NAME` that is not), safe mode stays on, because a
name that cannot be read cannot be ruled out. To override a match, restart with `ERGO_AERON_PROD_PATTERNS=` (empty), with
`ERGO_AERON_PROD` and `ERGO_AERON_SAFE` unset. Both variables can only be
changed where they are set, never from inside the tool.

In production safe mode (`[PROD SAFE: ...]`):

- The terminal UI's top line starts with the mark in white on red (bold and
  reversed with colour off), and the help (`?`) says what is off, why safe mode
  is on and how to override it.
- Before each tap of a stream's messages, from the start, the `w` picker, the
  Streams tab or the history, a box says what will be read and what it costs:
  passive (no client and no subscription), it reads the live log files, uses
  memory here and shows production data. `Enter` reads, `Esc` cancels, and
  nothing is read before `Enter`. It asks every time and remembers nothing. The
  Streams detail asks nothing: it reads the header of one log file (352 bytes),
  no message, and closes the file again; its `last message` line says `not read
  in production (w reads it after asking)`.
- A command prints one line with the mark on standard error, red on a terminal
  that takes colour, never on standard output or in JSON. `messages` and `log`
  add the same warning to it, and ask nothing, so they still pipe.

Safe mode guards against mistakes. It is not a security boundary: whoever can
run the binary or unset the variables can do what the tool refuses. Control
who may do that with RBAC on `kubectl exec`
([In Kubernetes](kubernetes.md)). A pod that sets `ERGO_AERON_SAFE=1` in its
environment starts every run in safe mode.

## History

`ergo-aeron-tools` remembers what it was used with, so it is easier to open again:

Attached means reading an existing driver's files. Embedded means joining
through the tool's own driver. Use `--no-history` to prevent history reads and
writes for this run.

| Remembered | Used for |
|---|---|
| aeron directories that were read (attached) | `history` |
| a stream of an attached driver, or a channel and stream joined embedded, with the schema sources loaded with it | the screen's picker (`o` or `F7`), which reopens it with those schemas; `messages` without `--schema` offers them on standard error |
| schema sources: file paths, directories and URLs, never the schema text | the picker loads one (a URL only at start, with `--schema`); a path no longer there shows as `schema (missing)` and is skipped when a stream's schemas are reloaded |
| archive directories (`--archive-dir`) and archive control channels with their stream (`--control`) | `history`; a control channel is kept only when every parameter is one of Aeron's own, so a value typed where a credential might go is never written |

```text
{{#include ../../../aeron-tools/tests/book/history.txt}}
```

The file is `$XDG_STATE_HOME/ergo-aeron/history.json`, else
`~/.local/state/ergo-aeron/history.json` (on macOS too), written owner-only
(the directory 0700, the file 0600). It keeps the newest 200 entries and 64
schema sources per stream. It holds names only: no message, and no URL with
user information, a query or a fragment, where a credential would sit. A
channel URI is kept as typed (no Aeron 1.54 channel parameter is a
credential); an archive control channel only when every parameter is one of
Aeron's own, so a value typed under any other key is never written.

Each run writes the whole file through a temporary file of its own name,
renamed into place, so two runs saving at once never leave a torn file. The
last one to save wins: it writes what it read at its start plus what it
did, so a long screen session that ends after a shorter command forgets that
command's entries (and `history clear` run meanwhile).

Read back, the file is untrusted: one that is corrupt, larger than 1 MiB or
unreadable is ignored with one notice on standard error, and a directory
that cannot be written turns history off with one notice. Neither stops the
command. A run that remembered nothing (a refused command, a dry run) writes
nothing, and a command that safe mode or `driver terminate` refuses does not
even read the history. `--no-history` reads and writes nothing; `history` lists the
entries (table or JSON lines) and `history clear` forgets them.
