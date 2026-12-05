# `ergo-aeron`

`ergo-aeron` shows what an Aeron media driver is doing: every counter with its
rate, one row per stream with every position and which subscriber holds the
publisher back, the error log, the loss report, the driver's own metadata,
and one stream's messages decoded with your SBE schemas. It reads the
driver's `cnc.dat` and `loss-report.dat` and, for messages, the stream's log
file. For these tabs it starts no
Aeron client and adds no subscription, so the driver and its publishers
cannot tell it is there (the archive tabs' `--control` session is a client:
[Archive tabs](archive.md)). That is attached mode, the default; with
`--embedded` it runs a driver of its own and can join a stream named by its
channel as a guarded receiver instead ([Attached or embedded](modes.md)).

## Install

It is the crate `ergo-aeron-tools`. Aeron's C is built from source: the build
needs CMake, a C compiler and libclang (on Linux also the `uuid` and `libbsd`
development packages), and, for the archive client's codecs, a JDK 17 or newer
with network access the first time (Aeron's Gradle).

```sh
cargo install ergo-aeron-tools
# No JDK: no `recordings`, `recording`, `replay` or `--control`.
cargo install ergo-aeron-tools --no-default-features --features cli,tui,static
# From a checkout of the repository:
cargo install --path aeron-tools
```

Without `archive` (`--no-default-features --features cli,tui,static`),
`recordings`, `recording`, `replay` and `--control` are not there
([Archive tabs](archive.md)).

Then, where the driver's directory is visible:

```sh
ergo-aeron --aeron-dir /dev/shm/aeron
```

| Feature | Default | Adds |
|---|---|---|
| `cli`, `tui` | yes | the subcommands and the terminal UI |
| `static` | yes | Aeron linked into the binary, so it runs from wherever it is copied. Without it the program needs `libaeron` on the loader path, so keep it for an installed binary |
| `archive` | yes | the archive control reader ([Archive tabs](archive.md)); the one part that needs a JDK |
| `http` | no | `--schema https://...` |

With no subcommand on a terminal it opens the screen below. With a
subcommand it prints and exits, so every tab also works in a pipe
([In scripts and pipes](cli.md)). `--aeron-dir` defaults to `AERON_DIR`, then
to Aeron's own default directory.

In a checkout of the repository, `just run-sample` starts a driver with live
SBE publishers and consumers and opens `ergo-aeron` on them (CMake and a C
compiler); `just run-sample archive` adds a Java Aeron Archive recording the
streams (also JDK 17 or newer). Streams and keys:
[`samples/README.md`](https://github.com/mimran1980/ergon/blob/main/samples/README.md#watch-it-live-just-run-sample).
For a driver in a cluster, see [In Kubernetes](kubernetes.md).

To see a driver with trouble in it, start the example driver: one IPC
stream (1001) whose only subscriber never polls, so its publisher sits at its
limit, one (1002) carrying a car-schema message every 20 ms, and one refused
endpoint in the error log. Ctrl-C stops it and removes its directory.

```sh
cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron
cargo run -p ergo-aeron-tools --bin ergo-aeron -- --aeron-dir target/fixture-aeron \
    --schema sbe/tests/fixtures/schemas/car.xml
```

The Messages tab is [Live messages](messages.md). With `--control URI` or
`--archive-dir DIR` the screen gains an Aeron Archive's tabs, Recordings,
Payload and Archive dir ([Archive tabs](archive.md)); `--archive-dir` alone
opens with no driver, and an archive seen in the driver's counters adds the
Recordings tab by itself.

## The screen

```text
{{#include ../../../aeron-tools/tests/book/screen-streams.txt}}
```

The top line says the tool is read-only, or `[WRITE]` when started with
`--write` ([the one write action](driver.md#in-the-terminal-ui)) (and, in
embedded mode, `[LIVE RECEIVER]`), then the directory, the driver's
pid and the age of its heartbeat. The second line is the health verdict
(`OK`, `WARN` or `ALARM`) with its first reason; [Driver tabs and Aeron's own
tools](driver.md#health) lists what it watches. Then the tabs, then the
filter line, then the list.

{{#include ../../../aeron-tools/tests/book/parity.md}}

## Keys and mouse

Every action has a vim key and a plain key:

{{#include ../../../aeron-tools/tests/book/keys.md}}

`/` opens the filter: a regular expression over the whole row (`bytes rec`
or `bytes.*received` finds `Bytes received`); a query with no capital
ignores case. A pattern that is not one yet, half typed, is matched as
written, and the filter line says so. The list keeps its order, and the
matched text is highlighted. Enter keeps the filter, Esc drops it.

The mouse does the same: click a tab, a row or a column header (again to
reverse, a third time to unsort), and the wheel scrolls. `M` turns mouse
capture off so the terminal can select text ([Copy and
select](cli.md#copy-and-select)). The selection stays
on the same counter or stream while the values change and the rows move.

Space pauses the tables; the health line stays live. `m` marks: the `since
mark` column counts from that moment, and the health line forgets warnings
older than the mark, which is how to watch a test run from a clean start.
`Enter` opens the selected row's detail; on the Streams tab it starts with
the main fields of the stream's log ([log inspector](driver.md#log-inspector)). On the Counters tab a sparkline
under the list shows the selected counter's change per read. On the Streams
tab `w` shows the selected stream's messages (on the Recordings tab it replays
the selected recording), and `o` (or `F7`) opens the
history of streams, channels and schemas used before ([history](modes.md#history)).
