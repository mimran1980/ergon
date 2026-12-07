# ergo-aeron-tools

`ergo-aeron` shows what an [Aeron](https://github.com/aeron-io/aeron) media
driver is doing: every counter with its rate, one row per stream with every
position and which subscriber holds the publisher back, the error log, the loss
report, the driver's metadata, and one stream's messages decoded with your SBE
schemas. It has a terminal UI and a subcommand per tab, and reads an Aeron
Archive too.

By default it is **PASSIVE**: it reads the driver's files and starts no Aeron
client and adds no subscription, so the driver and its publishers cannot tell
it is there. The archive's `--control` (or `c` on the Recordings tab) makes it a
**CLIENT**, and `--embedded` makes it **EMBEDDED** (a driver of its own). The
top line of the screen always says which, and `?` explains how to move between
them.

Built for Aeron 1.54.3. Part of [ergon](https://github.com/mimran1980/ergon).
0.x alpha: any release may change the API. Written with heavy AI assistance
([disclosure](https://mimran1980.github.io/ergon/project/ai-assistance.html)).

## Install

Each [release](https://github.com/mimran1980/ergon/releases) has ready-built
binaries for Linux (x86_64 and arm64) and macOS (arm64), with Aeron linked in,
the default features and `http`, so `--schema https://...` works. Copy and run:

```sh
t=$(uname -m | sed s/arm64/aarch64/)-$(uname -s | sed 's/Darwin/apple-darwin/;s/Linux/unknown-linux-gnu/')
f=ergo-aeron-$t.tar.gz
u=https://github.com/mimran1980/ergon/releases/latest/download/$f
curl -fsSL --remote-name-all "$u" "$u.sha256" && { sha256sum -c "$f.sha256" || shasum -a 256 -c "$f.sha256"; } && tar -xzf "$f" ergo-aeron
./ergo-aeron --help
```

On Linux the binary needs glibc 2.28 or newer, `libbsd.so.0`, `libuuid.so.1`,
OpenSSL 3 (`libssl.so.3`), on arm64 `libatomic.so.1`, and, for HTTPS, the
system's CA certificates
(`apt-get install libbsd0 libuuid1 libssl3 ca-certificates`, on arm64 also
`libatomic1`): that is Debian 12,
Ubuntu 22.04, RHEL 9 or newer, or RHEL 8 with EPEL. `cargo binstall
ergo-aeron-tools` fetches the same binary.

The release also has a `.deb` and an `.rpm`, named like the archive, which
install these with it
(on the RHEL family enable EPEL first):

```sh
sudo apt-get install ./ergo-aeron-x86_64-unknown-linux-gnu.deb   # Debian, Ubuntu
sudo dnf install ./ergo-aeron-x86_64-unknown-linux-gnu.rpm       # Fedora, RHEL family
```

Or build it: Aeron's C is built from source, so the build needs, beyond Rust 1.99:

| For | Needs |
|---|---|
| every build | CMake, a C compiler, libclang; on Linux also the `uuid` and `libbsd` development packages (`uuid-dev libbsd-dev` on Debian and Ubuntu) |
| the `archive` feature (default) | a JDK 17 or newer, and network the first time: `rusteron-archive`'s build runs Aeron's Gradle |

```sh
cargo install ergo-aeron-tools

# No JDK: everything except `recordings`, `recording`, `replay` and `--control`.
cargo install ergo-aeron-tools --no-default-features --features cli,tui,static
```

The binary has Aeron linked in, so it runs from wherever it is copied. Keep the
`static` feature for an installed binary: without it the program needs
`libaeron` on the loader path.

## First three commands

Run them where the driver's directory is visible. `--aeron-dir` defaults to
`AERON_DIR`, then Aeron's default directory. The output below is from the
repository's example driver, which holds one publisher back on purpose.

```sh
ergo-aeron --aeron-dir target/fixture-aeron health --format table
```

```text
OK
```

```sh
ergo-aeron --aeron-dir target/fixture-aeron streams --format table
```

```text
stream     session  pub pos  pub limit  snd pos  snd limit  rcv hwm  rcv pos  subscribers (id@pos)  slowest  behind  headroom %  channel
  1001  -883088435    33792      32768        -          -        -        -  2@0                         2   33792         0.0  aeron:ipc?term-length=65536
  1002  -883088434    29280      61888        -          -        -        -  5@29280                     5       0       100.0  aeron:ipc?term-length=65536
```

```sh
ergo-aeron --aeron-dir target/fixture-aeron counters --type 0 --format table
```

The first lines of it:

```text
id  type     value  per s  since mark  label
 0     0         0      -           -  Bytes sent
 1     0         0      -           -  Bytes received
 2     0         0      -           -  Failed offers to ReceiverProxy
 3     0         0      -           -  Failed offers to SenderProxy
```

With no subcommand on a terminal, `ergo-aeron` opens the terminal UI. Press `?`
for the keys.

In a checkout of the repository, `just run-sample` (or `just run-sample
archive`) opens it on live publishers and consumers
([how](https://github.com/mimran1980/ergon/blob/main/samples/README.md#watch-it-live-just-run-sample)).

## What else it does

| Want | Command | Book |
|---|---|---|
| a stream's messages, decoded | `ergo-aeron messages --stream 1002 --schema schemas/` | [Live messages](https://mimran1980.github.io/ergon/ergo-aeron/messages.html) |
| what a value means (a number as a date or a price) | `--interpret`, or `--converters FILE` / `ERGO_AERON_CONVERTERS` (TOML rules) | [What the values mean](https://mimran1980.github.io/ergon/ergo-aeron/messages.html#what-the-values-mean) |
| what a counter means | `ergo-aeron counters --explain`, or `Enter` on the Counters tab | [Counters](https://mimran1980.github.io/ergon/ergo-aeron/counters.html) |
| an archive that is running | `--control 'aeron:udp?endpoint=HOST:8010' recordings` | [Archive tabs](https://mimran1980.github.io/ergon/ergo-aeron/archive.html) |
| a recording's messages (needs `--control`) | `--control aeron:ipc replay 3 --schema schemas/`, or `w` on the Recordings tab (Payload tab) | [Payload](https://mimran1980.github.io/ergon/ergo-aeron/archive.html#payload-replaying-a-recording) |
| an archive's directory, running or stopped | `--archive-dir DIR archive-dir` | [Archive tabs](https://mimran1980.github.io/ergon/ergo-aeron/archive.html) |
| each recording's lag | `ergo-aeron recording-lag` | [Recording lag](https://mimran1980.github.io/ergon/ergo-aeron/archive.html#recording-lag) |
| a log file's frames | `ergo-aeron log --stream 1001`, or `--file PATH` | [Log inspector](https://mimran1980.github.io/ergon/ergo-aeron/driver.html#log-inspector) |
| scripts | `--format json`, `--watch SECONDS`, `snapshot` | [Scripts and pipes](https://mimran1980.github.io/ergon/ergo-aeron/cli.html) |
| colour and icons | `--color auto\|always\|never`, `--icons nerd\|emoji\|unicode\|ascii\|auto`, `ERGO_AERON_ICONS`, `NO_COLOR` | [Colour and icons](https://mimran1980.github.io/ergon/ergo-aeron/cli.html#colour-and-icons) |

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
| Streams | `Enter`: publisher and subscriber clients (name, position, behind, slowest) and the last message; `w`: the stream's messages |
| Messages | `w`: pick a stream; `Enter`: preview; a line names the tapped stream's clients |

All of it is read from the driver's files: no client, no subscription.

## Names, not bare ids

Wherever a client, channel or counter shows, what the same read knows is shown
with it: a client's id and then its name, the channel's `alias=`, and the
stream, recording, archive and cluster ids a counter carries. `/` matches
either, and the JSON gains the fields.

## Aeron's own messages

The Aeron Archive, Cluster and Cluster mark schemas (Aeron 1.54.3) are built
in, so their messages show by name with no `--schema` and no JDK; your message
behind a cluster session header is decoded with your schema. Your schema wins
where an id clashes, and `--no-builtin-schemas` turns them off
([how](https://mimran1980.github.io/ergon/ergo-aeron/messages.html#aerons-own-messages)).

## Features

| Feature | Default | Adds | Needs to build |
|---|---|---|---|
| `cli` | yes | the subcommands; required for the binary | |
| `tui` | yes | the terminal UI | |
| `static` | yes | Aeron linked into the binary | |
| `archive` | yes | `recordings`, `recording`, `replay`, `--control` | JDK 17 or newer |
| `http` | no | `--schema https://...` | OpenSSL headers on Linux |

`java-tests` and `test-seams` are for the crate's own tests. The library without
`cli` and `tui` is a front-end-free core ([docs.rs](https://docs.rs/ergo-aeron-tools)).

## What writes, and the approval gate

| Does | Effect | Gate |
|---|---|---|
| every tab and subcommand but the one below | reads files, mapped or opened read-only | none needed |
| `driver terminate` | writes a terminate command into the driver's `cnc.dat` | `--write` **and** `--confirm PID@START_MS` of that driver instance; the driver's own termination validator then decides, and Aeron's default denies |
| `--embedded` | starts a media driver of the tool's own in a new directory; `--channel` joins a stream as a real receiver | never started unless asked for; read [the guards](https://mimran1980.github.io/ergon/ergo-aeron/modes.html#the-guards) first. A viewer that is a stream's only receiver paces its publisher; do not join an `fc=min` publisher |
| `--control` | an Aeron client and a control session on the archive, read requests only (`replay` also subscribes to what the archive sends back) | none; no credentials are sent |
| history | remembers directories, streams and schema paths in `~/.local/state/ergo-aeron/` (or `$XDG_STATE_HOME`) | `--no-history` turns it off |

**Safe mode** refuses `driver terminate`, `--write`, `--embedded`, `--control`
(so `recordings` and `recording`), `replay` and the terminal UI's
`c` / `F12`; reads stay on. It is on with `--safe`, with `ERGO_AERON_SAFE` set to
anything but empty or `0`, with `ERGO_AERON_PROD=REASON`, and when the host name
or `NODE_NAME` holds a part of `ERGO_AERON_PROD_PATTERNS` (comma separated,
default `prod`). Nothing in the tool turns it off. In production it also marks
the top line red and asks before each tap of a stream's messages. It guards
against mistakes and is not a security boundary: use RBAC on `kubectl exec`
([details](https://mimran1980.github.io/ergon/ergo-aeron/modes.html#safe-mode)).

In the terminal UI started with `--write`, `a` (or `F2`) on the Driver tab
lists the action, previews it, and sends it only when the `PID@START_MS` token
is typed. `driver terminate --dry-run` prints the preview and the token and
sends nothing. Every confirmed write is logged (`--action-log PATH`, default
`ergo-aeron/actions.log` under the state directory), and a write that cannot be
logged is refused. See
[Write actions](https://mimran1980.github.io/ergon/ergo-aeron/driver.html).

```sh
token=$(ergo-aeron driver --format json | jq -r '"\(.driver.pid)@\(.driver.start_ms)"')
ergo-aeron driver terminate --write --confirm "$token" --wait 5000
```

## In a Kubernetes pod

For a node's driver, [`k8s/ergo-aeron`](https://github.com/mimran1980/ergon/tree/main/k8s/ergo-aeron)
has an image, a read-only DaemonSet and the `kubectl aeron` plugin
([In Kubernetes](https://mimran1980.github.io/ergon/ergo-aeron/kubernetes.html)).
Anywhere else:

Aeron's directory is shared memory, so `ergo-aeron` must see the same one the
driver uses:

| Setting | Where |
|---|---|
| the driver's directory | run it in the driver's container (`kubectl exec`), or in a container of the same pod that mounts the same memory-backed `emptyDir` at the same path as `--aeron-dir` |
| reading | the driver tabs need read access to `cnc.dat`, `loss-report.dat` and, for `messages` and `log`, the log files, so run as a user that may read them |
| `driver terminate` | additionally needs `cnc.dat` writable; a driver started as the entry point is pid 1 in every pod, which is why the token also carries its start time |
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
`schemas/` are unchanged copies from Aeron 1.54.3 (Apache-2.0, Aeron's
authors).
