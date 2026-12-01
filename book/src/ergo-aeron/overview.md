# `ergo-aeron`

`ergo-aeron` shows what an Aeron media driver is doing: every counter with its
rate, one row per stream with every position and which subscriber holds the
publisher back, the error log, the loss report, the driver's own metadata,
and one stream's messages decoded with your SBE schemas. It reads the
driver's `cnc.dat` and `loss-report.dat` and, for messages, the stream's log
file. It starts no
Aeron client and adds no subscription, so the driver and its publishers
cannot tell it is there. That is attached mode, the default; with
`--embedded` it runs a driver of its own and can join a stream named by its
channel as a guarded receiver instead ([Attached or embedded](modes.md)).

It is the crate `ergo-aeron-tools` (in the repository, not on crates.io yet).
Run it through Cargo from the repository root:

```sh
cargo run -p ergo-aeron-tools --bin ergo-aeron -- --aeron-dir /dev/shm/aeron
```

The binary has Aeron linked in (feature `static`, on by default, as in every
crate of the repository: Aeron's C sources are built into a static library, so
CMake and a C compiler are needed; Java is not), so it runs from wherever it is
copied. Build it with `--no-default-features --features cli,tui` to find
`libaeron` by rpath to the build tree instead:

```sh
cargo build --release -p ergo-aeron-tools
target/release/ergo-aeron --aeron-dir /dev/shm/aeron
```

With no subcommand on a terminal it opens the screen below. With a
subcommand it prints and exits, so every tab also works in a pipe
([In scripts and pipes](cli.md)). `--aeron-dir` defaults to `AERON_DIR`, then
to Aeron's own default directory.

To try it without a driver of your own, start the example driver: one IPC
stream (1001) whose only subscriber never polls, so its publisher sits at its
limit, one (1002) carrying a car-schema message every 20 ms, and one refused
endpoint in the error log. Ctrl-C stops it and removes its directory.

```sh
cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron
cargo run -p ergo-aeron-tools --bin ergo-aeron -- --aeron-dir target/fixture-aeron \
    --schema sbe/tests/fixtures/schemas/car.xml
```

The Messages tab is [Live messages](messages.md).

## The screen

```text
{{#include ../../../aeron-tools/tests/book/screen-streams.txt}}
```

The top line says the tool is read-only (and, in embedded mode, `[LIVE
RECEIVER]`), then the directory, the driver's
pid and the age of its heartbeat. The second line is the health verdict
(`OK`, `WARN` or `ALARM`) with its first reason; [Driver tabs and Aeron's own
tools](driver.md#health) lists what it watches. Then the tabs, then the
filter line, then the list.

{{#include ../../../aeron-tools/tests/book/parity.md}}

## Keys and mouse

Every action has a vim key and a plain key:

{{#include ../../../aeron-tools/tests/book/keys.md}}

`/` opens the filter: the typed characters must appear in a row in order
(`bytrec` finds `Bytes received`); a query with no capital ignores case. The
list keeps its order, and the matched characters are highlighted. Enter keeps
the filter, Esc drops it.

The mouse does the same: click a tab, a row or a column header (again to
reverse, a third time to unsort), and the wheel scrolls. The selection stays
on the same counter or stream while the values change and the rows move.

Space pauses the tables; the health line stays live. `m` marks: the `since
mark` column counts from that moment, and the health line forgets warnings
older than the mark, which is how to watch a test run from a clean start.
`Enter` opens the selected row's detail; on the Streams tab it starts with
the main fields of the stream's log ([log inspector](driver.md#log-inspector)). On the Counters tab a sparkline
under the list shows the selected counter's change per read. On the Streams
tab `w` shows the selected stream's messages, and `o` (or `F7`) opens the
history of streams, channels and schemas used before ([history](modes.md#history)).
