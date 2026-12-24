# `ergo-aeron-tools`

`ergo-aeron-tools` shows what an Aeron media driver is doing: every counter with its
rate, one row per stream with every position and which subscriber holds the
publisher back, the error log, the loss report, the driver's own metadata,
and one stream's messages decoded with your SBE schemas. It reads the
driver's `cnc.dat` and `loss-report.dat` and, for messages, the stream's log
file. For these tabs it starts no
Aeron client and adds no subscription, so the driver and its publishers
cannot tell it is there. That is **PASSIVE** mode, the default. An archive
control session (`--control`, or `c` on the Recordings tab) makes it a
**CLIENT** of the live driver and archive ([Archive tabs](archive.md)), and
`--embedded` makes it **EMBEDDED**: a driver of its own that can join a stream
named by its channel as a guarded receiver ([Attached or embedded](modes.md)).
The top line of the screen always says which of the three it is.

## Which mode

| Command or tab | Mode | What it does to the live system |
|---|---|---|
| `counters`, `streams`, `errors`, `loss`, `driver`, `health`, `snapshot`, `log`, `messages`, `recording-lag`, `history`; the Counters, Streams, Errors, Loss, Driver and Messages tabs | PASSIVE | reads `cnc.dat`, `loss-report.dat` and log files; nothing is sent, so nothing can be felt |
| `archive-dir`; the Archive dir tab | PASSIVE | reads the archive's files (catalogue, mark file, recordings) read-only |
| `recordings`, `recording`, `replay` and the Recordings and Payload tabs with a control session | CLIENT | adds an Aeron client and an archive control session. Replay asks the archive to publish a recording and can cancel its own replay session |
| `--embedded` (any command, the screen) | EMBEDDED | starts a driver of its own and joins streams as a real receiver: a publisher with no other receiver is paced by it |
| `driver` actions with `--write` | PASSIVE reads, then a write | changes the driver; off unless `--write` and `--confirm` are given ([Driver tabs](driver.md)) |

In the terminal UI the screen starts PASSIVE unless `--control` or `--embedded`
is given. `c` (or `F12`) on the Recordings tab asks, then attaches a client
and the top line changes to CLIENT; the same key asks again, then detaches and
it is PASSIVE again once the client's readers have ended (also for `--control`
and `--embedded` runs, where `c` then asks for a channel again). EMBEDDED cannot be entered from a running screen, because
it starts a driver: quit and start with `--embedded`. `?` shows the mode, how
to move between modes and which keys work on the tab you are on. On the command
line, one line on standard error (`CLIENT: ...` or `EMBEDDED: ...`, both with `--embedded` and a client command) says so
before it connects; standard output and JSON are unchanged, and `--help` names
the mode of each command.

[Debugging with the command line](../debugging.md) says which command answers
which question, and which exit statuses to trust.

## Install

Each [release](https://github.com/mimran1980/ergon/releases) has ready-built
binaries for Linux (x86_64 and arm64) and macOS (arm64), with Aeron linked in,
the default features and `http`, so `--schema https://...` works. Copy and run:

```sh
t=$(uname -m | sed s/arm64/aarch64/)-$(uname -s | sed 's/Darwin/apple-darwin/;s/Linux/unknown-linux-gnu/')
f=ergo-aeron-tools-$t.tar.gz
u=https://github.com/mimran1980/ergon/releases/latest/download/$f
curl -fsSL --remote-name-all "$u" "$u.sha256" && { sha256sum -c "$f.sha256" || shasum -a 256 -c "$f.sha256"; } && tar -xzf "$f" ergo-aeron-tools
./ergo-aeron-tools --help
```

On Linux the binary needs glibc 2.28 or newer, OpenSSL 3 (`libssl.so.3`) and,
for HTTPS, the system's CA certificates
(`apt-get install libssl3 ca-certificates`): that is Debian 12, Ubuntu 22.04,
RHEL 9 or newer, or RHEL 8 with EPEL. `cargo binstall
ergo-aeron-tools` fetches the same binary.

The release also has a `.deb` and an `.rpm`, named like the archive, which
install these with it
(on the RHEL family enable EPEL first):

```sh
sudo apt-get install ./ergo-aeron-tools-x86_64-unknown-linux-gnu.deb   # Debian, Ubuntu
sudo dnf install ./ergo-aeron-tools-x86_64-unknown-linux-gnu.rpm       # Fedora, RHEL family
```

Or build the crate, `ergo-aeron-tools`. On Apple silicon and Linux (x86-64
glibc or musl, arm64 glibc) it links `ergo-aeron`'s prebuilt static Aeron, with
no CMake or C compiler. No other target builds. To compile Aeron for this
machine instead, set `ERGO_AERON_SYS_C_MARCH=native`, which needs CMake 3.30 or
newer, C and C++ compilers and `make`.

```sh
cargo install ergo-aeron-tools
# No archive control reader: `recordings`, `recording`, `replay` and `--control` exit 2.
cargo install ergo-aeron-tools --no-default-features --features cli,tui
# From a checkout of the repository:
cargo install --path aeron-tools
```

Without `archive` (`--no-default-features --features cli,tui`),
`recordings`, `recording`, `replay` and `--control` say `built without the
archive control reader` and exit 2 ([Archive tabs](archive.md)).

Then, where the driver's directory is visible:

```sh
ergo-aeron-tools --aeron-dir /dev/shm/aeron
```

| Feature | Default | Adds |
|---|---|---|
| `cli`, `tui` | yes | the subcommands and the terminal UI |
| `archive` | yes | the archive control reader ([Archive tabs](archive.md)) |
| `http` | no | `--schema https://...` |

With no subcommand on a terminal it opens the screen below. With a
subcommand it prints and exits, so every tab also works in a pipe
([In scripts and pipes](cli.md)). `--aeron-dir` defaults to `AERON_DIR`, then
to Aeron's own default directory.

In a checkout of the repository, `just run-sample` starts a driver with live
SBE publishers and consumers and opens `ergo-aeron-tools` on them. `just
run-sample archive` adds a Java Aeron Archive recording the streams (JDK 17 or
newer). It **deletes the previous run's sample recordings when it starts**, so
run it only when you do not need them. The viewer is read-only in both unless
you add `write`,
which unlocks `driver terminate` on the sample's own driver. Streams and keys:
[`samples/README.md`](https://github.com/mimran1980/ergon/blob/main/samples/README.md#watch-it-live-just-run-sample).
For a driver in a cluster, see [In Kubernetes](kubernetes.md).

To see a driver with trouble in it, start the example driver: one IPC
stream (1001) whose only subscriber never polls, so its publisher sits at its
limit, one (1002) carrying a car-schema message every 20 ms, and one refused
endpoint in the error log. Ctrl-C stops it and removes its directory.

> **Get permission first.** The example driver starts a real media driver,
> attaches a client to it and publishes messages. It **deletes the directory
> it is given when it starts and again when it stops**: give it a path that
> does not exist yet (a new name each run), never the directory of a driver or
> an archive you want to keep.

```sh
cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron-1
cargo run -p ergo-aeron-tools --bin ergo-aeron-tools -- --aeron-dir target/fixture-aeron-1 \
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
`--write` ([the one write action](driver.md#in-the-terminal-ui)), then its
mode in words and colour: `PASSIVE: files only, no Aeron client` (green),
`CLIENT: connected to <channel> as an Aeron client` (yellow; `connecting to`
until the archive has answered, `detaching from` while a detached client's
readers end) or `EMBEDDED: own driver, can slow a publisher` (bold red; both
marks, joined by `+`, when `--embedded` has an archive client), then the
directory, the driver's pid and the age of its heartbeat. On a terminal too
narrow for the whole line the mark is short (`PASSIVE`, `EMBEDDED`, or a client's
`CLIENT <channel>`, `CLIENT connecting <channel>`, `CLIENT retrying <channel>`,
`CLIENT detaching`), so the pid and the heartbeat stay. The second line is the health verdict
(`OK`, `WARN` or `ALARM`) with its first reason; [Driver tabs and Aeron's own
tools](driver.md#health) lists what it watches. Then the tabs, then the
filter line, then the list.

The filter line shows the keys that do something now: the tab's own first
(`w messages` on Streams, `w replay` on Recordings, `c connect` or `c detach`,
the detail's and preview's keys while one is open), and as many of the rest as
the terminal is wide. `? keys` is always there: it lists the keys of the tab
you are on and the modes, built from the same table the keys are read from. Open boxes (help, a picker, a prompt)
say their own keys.

`ergo-aeron-tools --tab streams` opens on that tab; each tab is named as its
subcommand.

{{#include ../../../aeron-tools/tests/book/parity.md}}

The screen ends on `q`, and also on SIGINT, SIGTERM and SIGHUP and when its
terminal goes away (a closed pty, a closed output): it restores the terminal
and exits within a second or two instead of waiting for keys that cannot come.
It builds only the tab on show on each refresh; the other tabs keep their
selected row and find it again when shown.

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
`Enter` opens the selected row's detail; on the Streams tab it shows the
stream's clients and last message ([Streams](driver.md#streams)). On the Counters tab a sparkline
under the list shows the selected counter's change per read. On the Streams
tab `w` shows the selected stream's messages (on the Messages tab it picks a
stream; on the Recordings tab it replays
the selected recording), and `o` (or `F7`) opens the
history of streams, channels and schemas used before ([history](modes.md#history)).
