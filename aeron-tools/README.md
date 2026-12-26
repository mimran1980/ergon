# ergo-aeron-tools

[![Book](https://img.shields.io/badge/book-mimran1980.github.io%2Fergon-blue)](https://mimran1980.github.io/ergon/ergo-aeron-tools/overview.html)

`ergo-aeron-tools` shows what an [Aeron](https://github.com/aeron-io/aeron) media
driver is doing: every counter with its rate, one row per stream with every
position and which subscriber holds the publisher back, the error log, the loss
report, the driver's metadata, and one stream's messages decoded with your SBE
schemas. It has a terminal UI and a subcommand per tab, and reads an Aeron
Archive too.

![The terminal screen on the example driver: a held stream and its subscriber, a counter explained, the error log, decoded messages and help](https://raw.githubusercontent.com/mimran1980/ergon/main/book/src/ergo-aeron-tools/tui.gif)

By default it is **PASSIVE**: it reads the driver's files and starts no Aeron
client and adds no subscription, so the driver and its publishers cannot tell
it is there. The archive's `--control` (or `c` on the Recordings tab) makes it a
**CLIENT**, and `--embedded` makes it **EMBEDDED** (a driver of its own). The
top line of the screen always says which, and `?` explains how to move between
them.

Built for Aeron 1.54.4. Part of [ergon](https://github.com/mimran1980/ergon).
0.x alpha: any release may change the API. Written with heavy AI assistance
([disclosure](https://mimran1980.github.io/ergon/project/ai-assistance.html)).

Its Aeron client and its embedded driver come from
[ergo-aeron](https://crates.io/crates/ergo-aeron) ([book](https://mimran1980.github.io/ergo-aeron/)).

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

Or build it, with Rust 1.99 or newer. On Apple silicon and Linux (x86-64 glibc
or musl, arm64 glibc) it links `ergo-aeron`'s prebuilt static Aeron, with no
CMake or C compiler. No other target builds. To compile Aeron for this machine
instead, set `ERGO_AERON_SYS_C_MARCH=native`, which needs CMake 3.30 or newer,
C and C++ compilers and `make`.

```sh
cargo install ergo-aeron-tools

# Without the archive control reader: everything except `recordings`,
# `recording`, `replay` and `--control`.
cargo install ergo-aeron-tools --no-default-features --features cli,tui
```

The binary has Aeron linked in, so it runs from wherever it is copied.

## First three commands

Run them where the driver's directory is visible. `--aeron-dir` defaults to
`AERON_DIR`, then Aeron's default directory. The output below is from the
repository's example driver, which holds one publisher back on purpose.

```sh
ergo-aeron-tools --aeron-dir target/fixture-aeron health --format table
```

```text
WARN
  IPC stream 1001 session -1101031012: publisher at its limit, slowest subscriber 33792 bytes behind
  Errors: version=1.54.4 commit=+guilty: 1
```

`WARN` is the right verdict here (exit 0): the held subscriber and the refused
endpoint are what the example driver is built to show. On a busy machine
`health` may add cycle-time lines.

```sh
ergo-aeron-tools --aeron-dir target/fixture-aeron streams --format table
```

```text
stream      session  pub pos  pub limit  snd pos  snd limit  rcv hwm  rcv pos  subscribers (id@pos)  slowest  behind  headroom %  alias  writer  readers  channel
  1001  -1101031012    33792      32768        -          -        -        -  2@0                         2   33792         0.0  -      1       1        aeron:ipc?term-length=65536
  1002  -1101031011    46400      78528        -          -        -        -  5@46400                     5       0       100.0  -      1       1        aeron:ipc?term-length=65536
```

```sh
ergo-aeron-tools --aeron-dir target/fixture-aeron counters --type 0 --format table
```

The first lines of it:

```text
id  type     value  per s  since mark  label
 0     0         0      -           -  Bytes sent
 1     0         0      -           -  Bytes received
 2     0         0      -           -  Failed offers to ReceiverProxy
 3     0         0      -           -  Failed offers to SenderProxy
```

With no subcommand on a terminal, `ergo-aeron-tools` opens the terminal UI. Press `?`
for the keys.

In a checkout of the repository, `just run-sample` (or `just run-sample
archive`) opens it on live publishers and consumers
([how](https://github.com/mimran1980/ergon/blob/main/samples/README.md#watch-it-live-just-run-sample)).

## What else it does

| Want | Command | Book |
|---|---|---|
| a stream's messages, decoded | `ergo-aeron-tools messages --stream 1002 --schema-dir schemas --recursive` | [Live messages](https://mimran1980.github.io/ergon/ergo-aeron-tools/messages.html) |
| what a value means (a number as a date or a price) | `--interpret`, or `--converters FILE` / `ERGO_AERON_CONVERTERS` (TOML rules) | [What the values mean](https://mimran1980.github.io/ergon/ergo-aeron-tools/messages.html#what-the-values-mean) |
| what a counter means | `ergo-aeron-tools counters --explain`, or `Enter` on the Counters tab | [Counters](https://mimran1980.github.io/ergon/ergo-aeron-tools/counters.html) |
| an archive that is running | `--control 'aeron:udp?endpoint=HOST:8010' recordings` | [Archive tabs](https://mimran1980.github.io/ergon/ergo-aeron-tools/archive.html) |
| a recording's messages (needs `--control`) | `--control aeron:ipc replay 3 --schema schemas/`, or `w` on the Recordings tab (Payload tab) | [Payload](https://mimran1980.github.io/ergon/ergo-aeron-tools/archive.html#payload-replaying-a-recording) |
| an archive's directory, running or stopped | `--archive-dir DIR archive-dir` | [Archive tabs](https://mimran1980.github.io/ergon/ergo-aeron-tools/archive.html) |
| each recording's lag | `ergo-aeron-tools recording-lag` | [Recording lag](https://mimran1980.github.io/ergon/ergo-aeron-tools/archive.html#recording-lag) |
| a log file's frames | `ergo-aeron-tools log --stream 1001`, or `--file PATH` | [Log inspector](https://mimran1980.github.io/ergon/ergo-aeron-tools/driver.html#log-inspector) |
| scripts | `--format json`, `--watch SECONDS`, `snapshot` | [Scripts and pipes](https://mimran1980.github.io/ergon/ergo-aeron-tools/cli.html) |
| colour and icons | `--color auto\|always\|never`, `--icons nerd\|emoji\|unicode\|ascii\|auto`, `ERGO_AERON_ICONS`, `NO_COLOR` | [Colour and icons](https://mimran1980.github.io/ergon/ergo-aeron-tools/cli.html#colour-and-icons) |

In the terminal UI the archive tabs come with `--control` or `--archive-dir`
(`--archive-dir` alone opens with no driver). Without `--control`, an archive
seen in the driver's counters adds the Recordings tab by itself, and `c` (or
`F12`) then asks to open its control session, which attaches a client to the
live driver and archive; nothing connects until you press `Enter`. While one is
attached the top line says `CLIENT: connecting to ...` and then `connected to ...`,
and `c` again detaches it (also with `--control` or `--embedded`).

The line under the tabs shows the keys that work where you are; `?` lists
them all. `--tab streams` (any subcommand name) opens on that tab.

| Where | Keys beyond moving, filtering and pausing |
|---|---|
| Streams | `Enter`: publisher and subscriber clients (name, position, behind, slowest) and the last message; `w`: the stream's messages; `A` (or `--archive-streams`): show, sort last or hide identified Archive streams |
| Messages | `w`: pick a stream; `Enter`: preview; `x` in the preview: toggle hex and ASCII |

All of it is read from the driver's files: no client, no subscription.

Passive taps from the Streams tab or Messages picker open the selected row's
channel. Starting with only stream and session IDs gives the local publication
preference over an image of the same session.

Use `--archive-streams hide` to omit healthy Archive traffic from Streams and the
Messages picker. Application streams, ambiguous rows, warnings and stopped rows
stay visible, and the picker shows how many candidates Hide omitted. The default
Archive request pair is `10@aeron:ipc`, replaced by repeatable
`--archive-control STREAM_ID@CHANNEL` arguments
([how streams are identified](https://mimran1980.github.io/ergon/ergo-aeron-tools/driver.html#archive-streams)).

## Names, not bare ids

Wherever a client, channel or counter shows, what the same read knows is shown
with it: a client's id and then its name, the channel's `alias=`, and the
stream, recording, archive and cluster ids a counter carries. `/` matches
either, and the JSON gains the fields.

## JSON and wire bytes

Message previews and `messages --format pretty` indent JSON objects and
arrays. `log` does the same for complete JSON payloads in single data frames.
Parsing is capped at 16 KiB and 32 levels of nesting. Press `x` in a message
preview or the Streams detail, or run `messages --raw` or `log --raw`, to
show the first 256 bytes in hex and printable ASCII. `[truncated]` marks
omitted bytes.

## Aeron's own messages

The Aeron Archive, Cluster and Cluster mark schemas (Aeron 1.54.4) are built
in, so their messages show by name with no `--schema` and no JDK; your message
behind a cluster session header is decoded with your schema. Your schema wins
where an id clashes, and `--no-builtin-schemas` turns them off
([how](https://mimran1980.github.io/ergon/ergo-aeron-tools/messages.html#aerons-own-messages)).

Use `--schema-dir DIR --recursive --glob '*-sbe.xml'` to load schemas at
startup within traversal, file count, size and expansion limits. The tool
reports each loaded or rejected schema on stderr. Add `--lenient` to keep
scanning past a bad file and recover compatible duplicate declarations.

## Features

| Feature | Default | Adds | Needs to build |
|---|---|---|---|
| `cli` | yes | the subcommands; required for the binary | |
| `tui` | yes | the terminal UI | |
| `archive` | yes | `recordings`, `recording`, `replay`, `--control` | |
| `http` | no | `--schema https://...` | OpenSSL headers on Linux |

`java-tests` and `test-seams` are for the crate's own tests. The library without
`cli` and `tui` is a front-end-free core ([docs.rs](https://docs.rs/ergo-aeron-tools)).

## What writes, and the approval gate

| Does | Effect | Gate |
|---|---|---|
| every tab and subcommand but the one below | reads files, mapped or opened read-only | none needed |
| `driver terminate` | writes a terminate command into the driver's `cnc.dat` | `--write` **and** `--confirm PID@START_MS` of that driver instance; the driver's own termination validator then decides, and Aeron's default denies |
| `--embedded` | starts a media driver of the tool's own in a new directory; `--channel` joins a stream as a real receiver | never started unless asked for; read [the guards](https://mimran1980.github.io/ergon/ergo-aeron-tools/modes.html#the-guards) first. A viewer that is a stream's only receiver paces its publisher; do not join an `fc=min` publisher |
| `--control` | an Aeron client and a control session on the archive, read requests only (`replay` also subscribes to what the archive sends back) | none; no credentials are sent |
| history | remembers directories, streams and schema paths in `~/.local/state/ergo-aeron/` (or `$XDG_STATE_HOME`) | `--no-history` turns it off |

**Safe mode** refuses `driver terminate`, `--write`, `--embedded`, `--control`
(so `recordings` and `recording`), `replay` and the terminal UI's
`c` / `F12`; reads stay on. It is on with `--safe`, with `ERGO_AERON_SAFE` set to
anything but empty or `0`, with `ERGO_AERON_PROD=REASON`, and when the host name
or `NODE_NAME` holds a part of `ERGO_AERON_PROD_PATTERNS` (commas or lines,
default `prod`). Nothing in the tool turns it off. In production it also marks
the top line red and asks before each tap of a stream's messages. It guards
against mistakes and is not a security boundary: use RBAC on `kubectl exec`
([details](https://mimran1980.github.io/ergon/ergo-aeron-tools/modes.html#safe-mode)).

In the terminal UI started with `--write`, `a` (or `F2`) on the Driver tab
lists the action, previews it, and sends it only when the `PID@START_MS` token
is typed. `driver terminate --dry-run` prints the preview and the token and
sends nothing. Every confirmed write is logged (`--action-log PATH`, default
`ergo-aeron/actions.log` under the state directory), and a write that cannot be
logged is refused. See
[Write actions](https://mimran1980.github.io/ergon/ergo-aeron-tools/driver.html).

A script never fetches the token itself. Read it in the `--dry-run` preview and
pass it:

```sh
ergo-aeron-tools --aeron-dir DIR driver terminate --write --confirm PID@START_MS --wait 5000
```

## In a Kubernetes pod

For a node's driver, [`k8s/ergo-aeron-tools`](https://github.com/mimran1980/ergon/tree/main/k8s/ergo-aeron-tools)
has an image, a read-only DaemonSet and the `kubectl aeron` plugin
([In Kubernetes](https://mimran1980.github.io/ergon/ergo-aeron-tools/kubernetes.html)).
Anywhere else:

Aeron's directory is shared memory, so `ergo-aeron-tools` must see the same one the
driver uses:

| Setting | Where |
|---|---|
| the driver's directory | run it in the driver's container (`kubectl exec`), or in a container of the same pod that mounts the same memory-backed `emptyDir` at the same path as `--aeron-dir` |
| reading | the driver tabs need read access to `cnc.dat`, `loss-report.dat` and, for `messages` and `log`, the log files, so run as a user that may read them |
| `driver terminate` | also needs `cnc.dat` writable; a driver started as the entry point is pid 1 in every pod, which is why the token also carries its start time |
| `--archive-dir` | mount the archive's volume, read-only is enough |
| `--embedded` | needs a writable memory-backed `emptyDir` (`--embedded-dir` a new directory under it) and a network path to the stream |
| history | `--no-history` where there is no writable home |
| terminal UI | `kubectl exec -it` |

Attached mode needs no extra capability and no node access. It is not pinned and
does not busy-spin; in a pod with exclusive CPUs, run it in a container on the
shared CPUs rather than on the driver's.

## Licence

Apache-2.0. The counter descriptions restate or quote Aeron's
`AeronCounters.java` (Apache-2.0, Aeron's authors). The three schemas under
`schemas/` are unchanged copies from Aeron 1.54.4 (Apache-2.0, Aeron's
authors).
