# What each counter means

The Counters tab lists every counter in the driver's `cnc.dat`. A counter's
number alone says little, so `ergo-aeron-tools` explains the one you select: what
it counts, what its value means, which values are normal and which are
worrying, what to check next, the ids it carries, and what it links to.

## Resolved ids

A counter's label starts with what its ids lead to, when an alias or a client
can be read for them, so `/` finds it by either:

```text
stream 1002/-88 (orders) by 9 md-writer | pub-pos (sampled): 1 -88 1002 aeron:ipc?alias=orders
```

Read `stream S/SESSION` as stream id then session id. The alias names the
channel. `by` names the owning client. Other letters stand for the ids named
beside them. A system counter has no such prefix.

| Counter | Shown before the label |
|---|---|
| publisher, sender and receiver positions and limits, subscriber positions | `stream S/SESSION (alias) by ID name` |
| channel status, local socket address | `(alias) by ID name` |
| recording position | the stream, plus `recording R archive A` |
| archive control session and other archive counters | `archive A control session S` and the client |
| cluster and service counters | `cluster C`, `service V`, `cluster session N` |
| client heartbeat | `client ID name` |
| system counters | nothing: they carry no id |

A client is always its id, with its name after it when its heartbeat label has
one. Nothing extra is read for this: it all comes from the counters of the
same read. The JSON gains `client_id`, `client_name`, `alias` and `context`.

## In the terminal

Select a counter and press `Enter`. Below the row's own columns the detail
shows:

Start with `what` for the quantity, then compare its value with `normal` and
`worrying`. Use ids in the key (the counter's identifying data) to find related
rows. `source` ties the explanation to Aeron.

| Line | What it says |
|---|---|
| `counter` | The counter's short name, and how far Aeron's source backs the text (below) |
| `what` | What it counts or tracks, in Aeron's words where it has them |
| `meaning` | What the value stands for |
| `value is` | The current value decoded, for a state, a channel status or the driver's version |
| `normal`, `worrying` | What a healthy and a worrying value look like |
| `support` | What a person debugging the node should read or check next |
| ids | Owner id (the client), registration id, stream, session, channel, recording, archive, cluster, service, cluster session and snapshot recording ids, when the counter carries them |
| links | The entities the counter leads to, one line each (below) |
| `key holds` | What the counter's key contains |
| `source` | The Aeron constant the entry comes from |

The detail is long, so `]` scrolls it down and `[` up (`F10`, `F11`).
`r` marks the next link and `f` jumps to it: to a counter on the Counters
tab, a stream on the Streams tab, or a recording on the Recordings or Archive
dir tab. A recording link with no archive tab open says so in the status line
and stays where it is. A filter that hides the target is cleared for the jump.

## On the command line

`ergo-aeron-tools counters --explain` prints the table, then one block per counter
with the same lines. The filters (`--type`, `--stream`, `--channel`) cut the
list, not the links: an owner or a sibling counter is found in the whole read.
At most 1000 counters are explained in one read, as each explanation looks
through the others for its links; past that the output says how many it left
out and the filters narrow the read.
With `--format json` each counter's object keeps its fields and gains:

Use `--explain` for this extra JSON. `Documented` has source support, `Listed`
has only a constant and `Unknown` has no matching definition. A null target
gives no row to open.

| Field | Holds |
|---|---|
| `description`, `meaning`, `normal`, `worrying`, `support` | The same text |
| `class` | `Documented`, `Listed` or `Unknown` |
| `explained_as`, `value_text`, `source`, `key` | The short name, the decoded value, the Aeron constant and what the key holds |
| `ids` | The ids the counter carries |
| `related` | The links: `label`, `text` and `target` (`null` for a fact, or an entity that is gone) |

Output without `--explain` is unchanged.

The back-pressure and cluster counters are worked through in
[Debugging with the command line](../debugging.md#why-is-a-publication-back-pressured).

## How far to trust the text

Each entry says how far Aeron's own source backs it, so a guess is never
passed off as documentation:

- **Documented.** The constant has a description in `AeronCounters.java` and
  code in the Aeron tree allocates the counter. The key layout and the states
  are read from that code. The advice (normal and worrying values, what to
  check) restates what the documented behaviour implies.
- **Listed only.** The constant is in `AeronCounters.java` and nothing else in
  the Java or C sources uses it (kernel-bypass and encryption transports, the
  cluster standby and transition module, selector and sequencer counters).
  The entry gives the constant's own line and says nothing about its values.
- **Unknown.** An id this Aeron does not define, from a newer driver or from
  an application (type ids from 1000 are free for applications): shown as
  `not documented for this Aeron version: type id N, label ...`.

The catalogue was read from Aeron 1.54.4. A tool built against another Aeron
fails its tests until the catalogue is read again. System counters are found
by their id, because that is how the driver numbers them; every other counter
by its type id.

## What a counter links to

Follow the link from the selected counter to the object on the right. `rec-pos`
is a recording position. A sibling tracks the same stream. Positions and gaps
count bytes. More headroom leaves more room to publish. Rising lag means more
data waiting.

| Link | When | Leads to |
|---|---|---|
| `owner` | The counter has an owner id | The owner's `client-heartbeat` counter, with its age; or a line saying the client no longer exists |
| `owns` | A `client-heartbeat` counter | The first eight counters that client owns, and how many more |
| `stream` | A stream position counter | The Streams row for its stream and session |
| `sibling` | A stream position counter | The stream's other counters, with their owners |
| `lag` | A stream position counter | The gaps between the stream's positions (below) |
| `channel status` | A stream position counter, or a local socket address | The `snd-channel` or `rcv-channel` counter with the same registration id, and its status |
| `stream`, `local address` | A channel status counter | The streams registered under it, and its bound socket address |
| `recording`, `recorded stream` | A `rec-pos` counter | The recording, and the stream being recorded with its lag |
| `recorded by` | A stream position counter | The `rec-pos` counters that record the stream, with the lag |
| `archive` | An archive counter | The other counters of the same archive id |
| `cluster`, `cluster counter` | A cluster counter | A summary of the cluster's role, election state, module state, commit position and leadership term, and its other counters |
| `snapshot recording` | A cluster recovery state | The recording each service loads on start |

The gaps in `lag` are computed only when both positions exist: publisher limit
minus publisher position (headroom before back pressure), publisher position
minus sender position (what the sender still has to send), sender limit minus
sender position, receiver high-water mark minus receiver position (loss not
yet repaired), and for each subscriber the stream's head minus its position.
The head is the publisher for IPC and for a spy, the receiver's high-water
mark for a network image.

## The reference

Use system id for type 0 and type id for the other families. Find the driver,
archive or cluster row, compare **Normal** with **Worrying**, then follow
**Check next**. Read positions in bytes and cycle times in nanoseconds. Compare
changes in totals over equal intervals. More errors or greater lag are worse.
State codes have no size ranking.

The state table maps codes to names. The key table lists ids stored with each
counter. **Listed only** gives the type id, constant, subsystem and available
description. A name alone supplies no unit or healthy range.

{{#include ../../../aeron-tools/tests/book/counters-reference.md}}
