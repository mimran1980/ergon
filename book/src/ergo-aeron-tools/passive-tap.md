# Why the viewer is passive

A subscriber can slow a publisher by limiting how far it can write. IPC is local
transport. A spy reads a local network publication. An image is the receiver's
copy of an incoming stream. The window is a byte allowance beyond the position
that controls the limit.

| Stream | What holds the publisher back |
|---|---|
| IPC publication | its limit is the slowest subscriber's position plus the term window |
| Network publication with a spy | spies count in the publisher's limit, as the sender does |
| Image received from another host | the slowest subscriber sets the status message, so the remote sender's window |

So a viewer that subscribes and then stops reading (a paused screen, a pipe
nobody reads) holds the publisher at its limit. `tether=false` only bounds the
hold: an untethered subscriber that falls behind still counts until the
driver's untethered window timeout passes.

In attached mode the passive tap reads the stream's log file, the file
the driver itself writes the stream into, and the counters that say how far
the stream has gone:

{{#include passive-tap.html}}

## What the tap reads

Use a publication for local sends, including same-host IPC, and an image for
incoming traffic. The registration id selects the file. The counter type selects
the upper byte position for that read. A higher position means more progress in
that session.

| Stream | Log file | Read up to |
|---|---|---|
| IPC or network publication on this driver | `publications/<registration id>.logbuffer` | the publisher position counter (type 12) |
| Image this driver receives | `images/<registration id>.logbuffer` | the receiver position counter (type 5), the end of the data with no gap |

The registration id is in the counter's key, and the log's own metadata names
it again; the tap checks that they agree. Each frame header's term id and
term offset must be the ones its position implies, so a frame the publisher
has since written over is never taken for the one the tap wanted.

## What it costs: messages can be missed

The driver cleans a log behind its slowest reader, and the tap is not one of
its readers:

A term is one reusable section of the log. The second column shows how far the
driver can clear old bytes. A local IPC reader, a spy on a network send and a
subscriber to an incoming image protect different amounts of history. The
passive tap protects none.

| Stream | Cleaned up to |
|---|---|
| IPC publication | the slowest subscriber's position |
| Network publication | one term behind the sender and its spies |
| Image | one term behind the slowest subscriber |

So a tap that falls behind loses messages: it skips forward to data that is
still there and counts the bytes it skipped (`skipped` on the Messages tab's
status line; `fell behind: skipped N bytes` on standard error from the
command line). A fragmented message cut by a skip is counted as `cut`. On IPC
the slack is smallest. The driver cleans when the slowest subscriber has
moved an eighth of the term window past the last clean, and cleans up to that
subscriber before it raises the publisher limit; so once the slowest
subscriber is that far past `limit - window`, the tap takes the subscriber's
own position as the floor and drops what lies behind it. It reads every
millisecond on a thread of its own; a messages screen that draws slowly drops
messages from its own queue instead (`dropped`), never from the stream.

The reads are bounded. A poll takes the new frames of a term in reads of at
most 64 KiB (one 4 KiB read when nothing is new), by offset with `pread`, not
one system call a frame. After a poll that found data the thread rests as long
as the poll took, between 1 ms and 100 ms, so a stream that never stops
arriving costs about half a core at most, and what the tap could not read in
time is counted as `skipped`, never slowing the publisher.

After each copy the tap reads the floor again and drops the frames below it,
and it reads each frame's header again after its body. A frame that fails
either check is skipped, never shown. Not covered: an untethered IPC
subscriber that the driver has set resting is left out of the driver's own
slowest position but not out of the tap's, so while one rests the tap can
trust a frame the driver is already cleaning.

A stream that joined mid-term (an image of a stream already running) starts
with zeros the driver never wrote: the tap starts at its first frame and
counts nothing as skipped. A driver restarted in the same directory ends the
tap (the stream has closed).

## In a pod

The tap needs the driver's aeron directory mounted readable, as the other
tabs do: `cnc.dat`, and the `publications` and `images` folders beside it. It
needs no write access and starts no Aeron client, so the volume can be
mounted read-only.
