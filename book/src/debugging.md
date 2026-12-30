# Debugging with the command line: for developers and AI agents

`sbe-inspect` ([`ergo-sbe-inspect`](inspect/overview.md)) checks SBE
schemas and bytes. `ergo-aeron-tools` reads an Aeron driver, its streams, its
archive and a cluster's counters. The commands on this page were run against
the repository's fixtures, or against a driver, an archive and a one-member
cluster started for the purpose (Aeron 1.54.4). The outputs are what they
printed, though some are excerpts or from an earlier run. Paths, process ids,
session ids, offsets, payloads and times differ on every run. A statement about
a case that was not run says "by the source". `...` marks output left out.

Use `sbe-inspect` for Simple Binary Encoding files and `ergo-aeron-tools` for a
driver. `bin` reads bytes, `single` expects one frame and `--strict` rejects
unrecognised input. JSON gives named fields. `--safe` or `ERGO_AERON_SAFE=1`
blocks active operations. `--no-history` disables local history. Replace `N`
with the stream id. Type 201 with `--explain` identifies the node's role, only
one part of cluster health.

| Question | Start with |
|---|---|
| [Is my schema valid?](#is-my-schema-valid) | `sbe-inspect schema.xml --input bin < /dev/null` |
| [Is this frame valid?](#is-this-frame-valid) | `sbe-inspect schema.xml --input bin --framing single --format json --strict < frame.bin` |
| [Did my schema change break the wire?](#did-my-schema-change-break-the-wire) | the same bytes through the old and the new schema |
| [Does it agree with sbe-tool?](#does-it-agree-with-sbe-tool) | `cargo test -p ergo-sbe-inspect --test sbe_tool_json` |
| [Is my driver alive?](#is-my-driver-alive) | `ergo-aeron-tools --safe --no-history health` |
| [Why is a publication back-pressured?](#why-is-a-publication-back-pressured) | `ergo-aeron-tools --safe --no-history streams` |
| [What is on the stream?](#what-is-on-the-stream) | `ergo-aeron-tools --safe --no-history messages --stream N` |
| [Is the archive recording?](#is-the-archive-recording) | `ergo-aeron-tools --safe --no-history recording-lag` |
| [Is the cluster healthy?](#is-the-cluster-healthy) | `ergo-aeron-tools --safe --no-history counters --type 201 --explain` |
| [How do I let an LLM use the tools?](llms.md) | `ERGO_AERON_SAFE=1` in its environment, then `health` |

`schema.xml` and `frame.bin` stand for your own schema file and a file that
holds one frame.

> **For AI agents** ([one page with the commands, exit codes and limits](llms.md))
>
> - Start every Aeron command with `--safe --no-history`. Safe mode refuses
>   every command that attaches a client, starts a driver or changes the
>   driver. A refusal exits 2 and says why safe mode is on (the flag, an
>   environment variable or a production name match). Do not switch it off
>   yourself.
> - Ask for `--format json`; on a terminal the default is a table. Read stdout
>   and stderr apart, and branch on the exit status of the command that
>   produced the data. In Bash, copy `${PIPESTATUS[0]}` on the line straight
>   after the pipeline (zsh spells it `pipestatus`). `set -o pipefail` says
>   that some stage failed, not which one, and a failing consumer can hide the
>   producer's status.
> - Exit 0 does not mean healthy. `health` exits 0 on `WARN`, `snapshot` exits
>   0 on a dead driver, and `recording-lag` exits 0 with no rows. Check the
>   fields, not only the status ([exit codes](#exit-codes)).
> - Diagnostics and warnings that leave the exit status at 0 go to stderr.
>   Read it. The reasons `health` gives are part of its result on stdout.
> - Read all of a command's output and never put `head` after a check. A closed
>   pipe can turn exit 1 into 0 ([exit codes](#exit-codes)).
> - Never run `recordings`, `recording`, `replay`, `k8s`, `--embedded` or
>   `driver terminate` unless the person who owns the system said so. They
>   attach a client, send traffic or change state.
> - Captured messages can hold customer data. Do not paste them into a
>   ticket unread.

## Before you start

Run the SBE commands from the repository root; the fixture paths on this page
are relative to it. Install [`ergo-aeron-tools`](ergo-aeron-tools/overview.md#install)
and [`sbe-inspect`](inspect/filter.md), or build both from a checkout with
`cargo build -p ergo-sbe-inspect -p ergo-aeron-tools`. That leaves
`target/debug/sbe-inspect` and `target/debug/ergo-aeron-tools`: call them by
path, or put `target/debug` on `PATH` to use the short names below.

```sh
sbe-inspect --help
ergo-aeron-tools --version
ergo-aeron-tools help messages
```

`ergo-aeron-tools` has three operating modes ([details](ergo-aeron-tools/modes.md)).

Start with PASSIVE for inspection. CLIENT sends requests to an archive. EMBEDDED
joins a stream and can slow its publisher. The list covers reads with default
options. A write such as `driver terminate` changes state.

| Mode | What it touches | Commands |
|---|---|---|
| PASSIVE | Files only, no Aeron client | `driver`, `health`, `snapshot`, `counters`, `streams`, `errors`, `loss`, `log`, `messages`, `recording-lag`, `archive-dir` |
| CLIENT | A client on the live driver and archive | `recordings`, `recording`, `replay` |
| EMBEDDED | A second media driver of its own | `--embedded` |

The Aeron examples use `$AERON_DIR` for the driver's directory and `--archive-dir`
for an archive. Any live driver will do. To reproduce the driver outputs, the
repository's fixture driver holds stream 1001 back-pressured, publishes car
messages on stream 1002, and has one refused UDP endpoint in its error log.
Session ids differ on every start.

> **Live setup. Get permission first.** The fixture driver starts a real media
> driver, attaches a client to it and publishes messages. It **deletes the
> directory it is given when it starts and again when it stops**, so give it a
> path that does not exist yet, never an existing driver's or archive's
> directory.

```sh
cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron-1
```

It runs in that terminal until Ctrl-C. In a second terminal point the tools at
it:

```sh
export AERON_DIR="$PWD/target/fixture-aeron-1"
```

## Is my schema valid?

Name the file and give the inspector no input. Exit 0 and no output means the
schema loaded.

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin < /dev/null
```

An invalid schema exits 2 and says why.

```sh
sbe-inspect sbe/inspect/tests/fixtures/not-a-schema.xml --input bin < /dev/null
sbe-inspect sbe/tests/fixtures/schemas/invalid-type-ref.xml --input bin < /dev/null
sbe-inspect sbe/tests/fixtures/schemas/duplicate-message-id.xml --input bin < /dev/null
```

```text
sbe-inspect: sbe/inspect/tests/fixtures/not-a-schema.xml is not a valid SBE schema: missing root <messageSchema> element (sbe/inspect/tests/fixtures/not-a-schema.xml:4:1)
sbe-inspect: sbe/tests/fixtures/schemas/invalid-type-ref.xml is not a valid SBE schema: invalid type for field 'badField': NonExistentType (sbe/tests/fixtures/schemas/invalid-type-ref.xml:15:9)
sbe-inspect: sbe/tests/fixtures/schemas/duplicate-message-id.xml is not a valid SBE schema: resolution error: duplicate template id 1 for message AnotherMessageWithId1 (sbe/tests/fixtures/schemas/duplicate-message-id.xml:18:5)
```

Each ends with the file, line and column. A file that does not exist exits 2 too: `sbe-inspect: cannot read no-such.xml: No such file or directory (os error 2)`.

A directory given as a plain argument skips what does not load, prints one
stderr line per skipped file and exits 0 when at least one schema loaded. It reads
subfolders and links, and leaves out names that start with `..`, so a Kubernetes
ConfigMap mount is read once. Make an example directory holding one good schema
and two files that do not load:

```sh
mkdir schemas
cp sbe/tests/fixtures/schemas/car.xml sbe/tests/fixtures/schemas/invalid-type-ref.xml \
  sbe/inspect/tests/fixtures/not-a-schema.xml schemas/
sbe-inspect schemas/ --input bin < /dev/null
```

```text
sbe-inspect: skipped schemas/invalid-type-ref.xml: schemas/invalid-type-ref.xml is not a valid SBE schema: invalid type for field 'badField': NonExistentType (schemas/invalid-type-ref.xml:15:9)
sbe-inspect: skipped schemas/not-a-schema.xml: schemas/not-a-schema.xml is not a valid SBE schema: missing root <messageSchema> element (schemas/not-a-schema.xml:4:1)
```

If no schema loaded, the exit status is 2 and the message is
`sbe-inspect: no SBE schema was loaded`. That says nothing about why: the
directory may hold no `.xml` file (or `--glob` matched none), every file may
have failed to load, or the files may be XML whose root is not
`messageSchema`.

`--schema-dir` stops at the first schema that does not load (exit 2); with
`--lenient` it skips it and exits 0 if another schema loaded. A file whose
root is not `messageSchema` is ignored by the scan without a message.
`--recursive` and `--glob` choose which files are scanned. The third command
below needs a file such as `schemas/sub/car-sbe.xml`; a glob matches file
names, and without `--recursive` it never looks in `sub`.

```sh
sbe-inspect --schema-dir schemas --input bin < /dev/null
sbe-inspect --schema-dir schemas --lenient --input bin < /dev/null
sbe-inspect --schema-dir schemas --recursive --glob '*-sbe.xml' --input bin < /dev/null
```

To validate a release, name each schema file. Do not rely on a directory
argument or on `--lenient`. Loading does not run the stricter XSD check (by the
source, an unknown unprefixed attribute loads). A release that needs it parses
with `SchemaSource::with_xsd_validation()`.

## Is this frame valid?

Start with a frame that is known to be good. `--framing single` says the whole
input is one message. `--strict` makes anything unrecognised exit 1. The
inspector recognises structure, meaning whether the bytes read as a whole
message of the schema. It does not decide whether every value is valid (see
below).

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin --framing single \
  --format pretty --strict < sbe/inspect/tests/book/car.bin
```

```text
Car  Exact  schema 1 v1 (uk.co.real_logic.sbe.benchmarks)  template 1  wire v1 blockLength 41  108 bytes  complete  evidence: +enums valid, +chars printable, +text valid, +header ids found, +version equal, +ends exactly
  serialNumber: 1234
  modelYear: 2013
  available: T
  code: A
  ...
```

Exit 0. For a script, ask for JSON and test the fields that matter.

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin --framing single \
  --format json --strict < sbe/inspect/tests/book/car.bin \
  | jq -c '{message,class,template,consumed,complete,truncated,trailing,header}'
```

```text
{"message":"Car","class":"Exact","template":1,"consumed":108,"complete":true,"truncated":null,"trailing":null,"header":{"blockLength":41,"templateId":1,"schemaId":1,"version":1}}
```

The object also holds `schema`, `evidence` and `fields`. What `Exact` and
`--strict` do and do not prove:

`Exact` describes the header match. `complete` describes the layout. A null
`truncated` or `trailing` means no shortfall or surplus was reported. Check
`evidence` separately for values that count against the match.

| Proves | Does not prove |
|---|---|
| The header's ids match the schema (`Exact`) | That every value is valid: even the cut frame below is `Exact` |
| `--strict`: every byte was recognised as a message | That an enum, set or integer value is in range: it is only recorded as evidence with `"against": true`, and `--strict` still exits 0. A float is never range-checked, so bound it yourself |
| `complete` true, `truncated` and `trailing` null: the structure fits | That array elements are in range: by the source the inspector does not range-check them |

With the `available` byte of `car.bin` set to 7, the command above exits 0 and
the evidence list holds `{"kind":"invalid enum 7","against":true,"at":"available"}`.
So test `class`, `complete`, `truncated`, `trailing`, that no evidence has
`against` true, the `consumed` length and `header.schemaId` and
`header.templateId` you expect. For the value checks themselves, such as array
bounds, generate with `with_validate(true)` and call the decoder's `validate()`
([value validation](sbe/core-concepts/trust-boundary.md#value-validation-opt-in)).
`validate()` checks integers, enums and sets, not floats. Check a float field
against its declared maximum in your own code.

Write the output to a file and run `jq` only when the inspector succeeded. This
script exits 0 and prints `true` on the frame above. On the frame with the
invalid enum it prints `false` and exits 1. On the cut frame below, the
inspector's status 1 ends it, and a missing input file does too.

```sh
out=$(mktemp)
rc=0
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin --framing single \
  --format json --strict < sbe/inspect/tests/book/car.bin > "$out" || rc=$?
[ "$rc" -eq 0 ] || { echo "inspector exit $rc" >&2; exit "$rc"; }
jq -e '.class == "Exact" and .complete == true and .truncated == null and .trailing == null
  and ([.evidence[] | select(.against)] | length) == 0
  and .consumed == 108 and .header.schemaId == 1 and .header.templateId == 1' "$out"
```

### What a bad frame looks like

On a terminal the inspector explains what it found. To see the readings below,
run the commands in a terminal and not in a pipe. A frame cut after 60 bytes:

```sh
head -c 60 sbe/inspect/tests/book/car.bin > car-cut.bin
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin --framing single \
  --format pretty --strict < car-cut.bin
```

```text
Car  Exact  schema 1 v1 (uk.co.real_logic.sbe.benchmarks)  template 1  wire v1 blockLength 41  53 bytes  truncated at 53 (H4)  evidence: +enums valid, +chars printable, +header ids found, +version equal
  serialNumber: 1234
  ...
sbe-inspect: --strict: 60 bytes not recognised
```

The exit status is 1. `H4` says a group did not fit. The whole car frame read
with a schema that does not describe it (`example-schema.xml`) gives
`truncated at 8 (H3)`, the wire block length being shorter than the schema's,
followed by `Unknown, 100 bytes` and a hex dump. Five bytes give
`Unknown, 5 bytes`.

In a pipe, none of that is printed. The bytes come out unchanged on stdout,
whatever `--format` says, and stderr carries the count.

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin --framing single \
  --format json --strict < car-cut.bin > out.bin
```

```text
sbe-inspect: --strict: 60 bytes not recognised
```

Exit 1, and `out.bin` is not JSON. Check the exit status before you parse the
output, and use a terminal to find out why the frame is bad.

### A file of frames

`--framing` names how records are delimited. This capture holds two valid
cars and a record that is not an SBE message.

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin \
  --framing 'length-prefix u32 little-endian payload-only' \
  --format compact --strict < sbe/inspect/tests/book/filter-capture.bin > /dev/null
```

```text
sbe-inspect: --strict: 22 bytes not recognised
```

Exit 1. The 22 bytes are the middle record and its length. `--input lines`
decodes hex or base64 payloads inside log lines and leaves the rest of each line
as it was:

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --input lines --format compact \
  < sbe/inspect/tests/book/filter-log.txt
```

With no input at all, even `--strict` exits 0. Never put `head` after it: with
more output than the pipe holds, `| head -c 10` reports 0 for a run that alone
exits 1.

## Did my schema change break the wire?

Decode the same bytes with the old and the new schema and compare. The
repository has a pair: `example-schema.xml` (version 0) and
`example-extension-schema.xml` (version 1, which adds `uuid` and
`cupHolderCount`), and one frame written with the old schema.

```sh
F=sbe/tests/fixtures
sbe-inspect $F/schemas/example-schema.xml --input bin --framing single \
  --format pretty --strict < $F/car_example_baseline_data.sbe > old.txt
sbe-inspect $F/schemas/example-extension-schema.xml --input bin --framing single \
  --format pretty --strict < $F/car_example_baseline_data.sbe > new.txt
diff old.txt new.txt
```

Both inspector runs exit 0. `diff` exits 1 because the files differ, as it will
whenever you add fields. In a script, check the inspector's status and `diff`'s
status (0 same, 1 different, 2 trouble) separately. The new reader reads old
bytes with every value unchanged. Only the header line, which names the schema,
and the two new fields, absent from the old bytes, differ.

```text
1c1
< Car  Exact  schema 1 v0 (baseline)  template 1  wire v0 blockLength 45  207 bytes  complete  evidence: +enums valid, +chars printable, +text valid, +header ids found, +version equal, +ends exactly
---
> Car  Exact  schema 1 v1 (extension)  template 1  wire v0 blockLength 45  207 bytes  complete  evidence: +enums valid, +chars printable, +text valid, +header ids found, +ends exactly
20a21,22
>   uuid: absent
>   cupHolderCount: absent
```

`wire v0` shows the frame carries version 0 whichever schema reads it. Treat a
value that differs, a reading that is no longer `complete`, or an exit status
of 1 as a reason to investigate, not as proof that the wire broke. A reader of
an older version legitimately skips fixed fields that a newer writer added.
The inspector will not replace such a frame, because that would drop the
skipped bytes: it passes the frame through, says so in one line on stderr, and
`--strict` exits 1. A frame
that a version 2 writer made with 4 more bytes in its block, read with the
version 1 `car.xml`, did exactly that. Confirm with the generated old decoder
that it reads the frame, and compare the fields both schemas share.

For the other direction, an old reader and new bytes, capture a frame from
the new writer and run the same command with the old schema. The
repository holds no version 1 frame for this pair (`car_example_extension_data.sbe`
is also a version 0 frame). There is no command that compares two schema files.

## Does it agree with sbe-tool?

These build code, so run them in a development or CI checkout.

Use the golden file (saved generated Rust) for source changes, the oracle
(generated decoders) for values and wire parity for byte equality. `--check`
compares saved references without updating them. The acting version is the one
the sender put in the header.

| Question | Command | Needs |
|---|---|---|
| Is the checked-in generated source current? | `just check-golden` | Rust, `just` |
| Does the inspector agree with the generated decoders? | `cargo test -p ergo-sbe-inspect --test oracle_parity` | Rust |
| Do the inspector's fields agree with sbe-tool's `JsonPrinter`? | `cargo test -p ergo-sbe-inspect --test sbe_tool_json` | Rust (the references are checked in) |
| Are those references what sbe-tool prints now? | `./scripts/regenerate-sbe-inspect-json-reference.sh --check` | Java 17 or later, the `simple-binary-encoding` submodule |
| Are the generated reference codecs what sbe-tool generates now? | `./scripts/regenerate-sbe-tool-reference.sh --check` | Java 17 or later, Python 3, the submodule |
| Do generated encoders write the same bytes as sbe-tool? | `cargo test -p ergo-sbe --test sbe_tool_wire_parity_test` | Rust |
| The same for many schemas | `cargo test -p ergo-sbe --test sbe_tool_multi_schema_wire_parity_test` | Rust |
| Does sbe-tool read our bytes at every acting version 0 to 3 (and write identical v3 bytes)? | `cargo test -p ergo-sbe --test versioned_l3_sbe_tool_differential_test` | Rust |

`just check-sbe-references` runs the two reference checks and the script's
own self-test. Passing runs of the commands above print lines like these:

```text
golden regeneration: PASS
test result: ok. 2 passed; 0 failed; 0 ignored; ...
ok: 9 JsonPrinter references
sbe-tool d92e83ed63e097fa6706440479e62c615fdb243d
ok: 53 reference crates and 2 fixtures match sbe-tool d92e83ed63e097fa6706440479e62c615fdb243d
```

The first line is `just check-golden`, the second `oracle_parity`, the last three
the two reference scripts. A passing check prints the sbe-tool commit that is
checked out in the submodule; when a check fails, compare that commit with the
one the repository records (`git ls-tree HEAD simple-binary-encoding`) before
blaming the code.
The Java build may also print `WARNING` lines about C# and Go names on stderr.

To check what a generated decoder does with a short or invalid message, run
the three groups described in [Trust boundaries](sbe/feature-tour/trust-boundaries.md):

```sh
cargo test -p ergo-sbe --test comprehensive_test verify_function_detects_invalid_messages
cargo test -p ergo-sbe --test group_proof_state_test verify_
cargo test -p ergo-sbe --test validate_test
```

## Is my driver alive?

`health` reads the driver twice, one second apart, and prints one verdict.
`dir` and `pid` say which driver it judged.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" health --format json
```

```text
{"dir":"...","heartbeat_age_ms":198,"pid":28212,"reasons":["IPC stream 1001 session -1548096363: publisher at its limit, slowest subscriber 33792 bytes behind","Errors: version=1.54.4 commit=+guilty: 1",...],"verdict":"WARN"}
```

`WARN` is what the fixture driver is built to show. The reasons left out above
are cycle-time gauges, which are normal on a desktop
([what to make of them](ergo-aeron-tools/driver.md#health)).

Read the process status of `health` together with its reasons. IPC is local
transport. A publisher at its limit has no room to advance. Exit 0 alone cannot
rule this out.

| Exit | Meaning |
|---|---|
| 0 | `OK`, or `WARN` with reasons (for example a watched counter above zero, or an IPC publisher at its limit) |
| 1 | `ALARM`: the heartbeat is older than the liveness timeout or cleared (a watched counter that rises between the two reads also raises it, see [what `health` watches](ergo-aeron-tools/driver.md#health)) |
| 2 | The driver's files cannot be read |

After the driver is killed (SIGKILL), ten seconds or more later:

```text
{"dir":"...","heartbeat_age_ms":14999,"pid":28212,"reasons":["driver heartbeat 14999 ms old (liveness timeout 10000 ms): driver gone",...],"verdict":"ALARM"}
```

Exit 1. A driver set to delete its directory when it stops (the fixture driver
is) leaves nothing to read after a clean stop, so `health` exits 2 with
`cannot read the Aeron driver at ...: it has no cnc.dat: no driver has run in
this directory, or the driver deleted its files when it stopped ...`. A wrong
`--aeron-dir` says the same. After a client was killed without closing, `health` gives
`WARN`, exit 0, with `Client liveness timeouts: 1` among the reasons.

`driver` prints the driver's identity, the heartbeat age and `alive`, which is
false when the heartbeat is cleared or older than the liveness timeout. On a
dead driver, `driver`, `streams`, `counters`, `errors`, `loss`, `messages`,
`log --stream` and `recording-lag` still print what it left, say `driver gone` on stderr and exit 1 (`driver` did so on the
killed driver). A pipeline hides that status, see
[In scripts and pipes](ergo-aeron-tools/cli.md).

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" driver --format json
```

```text
{"alive":true,"driver":{"aeron_version":79364,"client_liveness_timeout_ns":10000000000,"cnc_version":512,"counter_metadata_buffer":33554432,"counter_values_buffer":8388608,"dir":"...","error_log_buffer":4194304,"heartbeat_ms":1797826770413,"pid":30192,"start_ms":1797826747382,"to_clients_buffer":1048704,"to_driver_buffer":1049344},"heartbeat_age_ms":105}
```

The heartbeat has not expired when `heartbeat_age_ms` is no more than
`client_liveness_timeout_ns / 1000000` (here 10000); `health` raises `ALARM`
above that, or when `heartbeat_ms` is negative (cleared by a driver that
closed). That does not prove the driver is alive: one that was killed a moment
ago still passes. Read twice, a second apart, and check that `heartbeat_ms`
advances (it did: 1797826770413, then 1797826771414). On the killed driver the
age was 13403.

`health` watches the driver's error, flow-control, timeout, invalid-packet and
similar counters, and warns when an IPC publisher is at its limit with a
subscriber behind. It gives a verdict only. Read `errors` and `streams` for the
detail.

`snapshot` prints everything as one JSON document, for a support bundle. Its
keys are `counters`, `driver`, `errors`, `health`, `losses`, `notes`, `streams`
and `taken_ms`.

## Why is a publication back-pressured?

`streams` has one row per stream.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" streams --format table
```

```text
stream     session  pub pos  pub limit  snd pos  snd limit  rcv hwm  rcv pos  subscribers (id@pos)  slowest  behind  headroom %  alias  writer  readers  channel
  1001  -117790723    33792      32768        -          -        -        -  2@0                         2   33792         0.0  -      1       1        aeron:ipc?term-length=65536
  1002  -117790722    69216      99424        -          -        -        -  5@69216                     5       0       100.0  -      1       1        aeron:ipc?term-length=65536
```

Stream 1001 has `headroom %` of 0.0 and subscriber 2 is 33792 bytes behind: its
publisher is back-pressured by a subscriber that does not poll. Stream 1002
has full headroom and no backlog. The `snd` and `rcv` columns are for UDP
streams and read `-` on IPC.

What the limits are and how to choose them: [Back pressure](https://mimran1980.github.io/ergo-aeron/docs/media_driver_configuration_and_backpressure_guide.html#back-pressure)
in the ergo-aeron book.

In JSON each stream is one line. The fields to read are `stream_id`,
`session_id`, `channel`, `headroom_pct`, `slowest` (the registration id of
the slowest subscriber), `slowest_backlog`, `sender_backlog`, `publisher`
(`position`, `limit`, `client_id`), `subscribers` (a list of `position`,
`registration_id`, `client_id`) and the objects `sender` and `receiver`, which are
`null` on IPC.

By the source, when the read was cut short (a driver with very many streams or
counters), the JSON output of `streams`, `counters`, `errors` and `loss` also
holds a line `{"partial":true,"notes":[...]}` that is not a data row. The notes
go to stderr too (table mode prints them on stderr only). A stream whose
subscriber details were cut carries `"subscriber_clients_partial":true`. Look
for that line, and read stderr, before you trust a missing row.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" streams --format json \
  | jq -r 'select(.headroom_pct != null and .headroom_pct < 10) | .stream_id'
```

```text
1001
```

`counters --explain` says in words what the numbers mean, with the lag already
computed:

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" counters --stream 1001 --explain --format table
```

```text
id  type  value  per s  since mark  label
47    12  33792      -           -  stream 1001/-117790723 by 1 | pub-pos (concurrent): 3 -117790723 1001 aeron:ipc?term-length=65536
48     1  32768      -           -  stream 1001/-117790723 by 1 | pub-lmt: 3 -117790723 1001 aeron:ipc?term-length=65536
49     4      0      -           -  stream 1001/-117790723 by 1 | sub-pos: 2 -117790723 1001 aeron:ipc?term-length=65536 @0

counter 47: pub-pos (concurrent): 3 -117790723 1001 aeron:ipc?term-length=65536
  ...
  worrying           Flat while the application says it is publishing, or a limit (pub-lmt) it has caught up with: the publisher is back-pressured.
  ...
    lag              pub-lmt - pub-pos = 0 bytes of headroom before back pressure (counters 48 and 47)
    lag              pub-pos - sub-pos = 33792 bytes behind its head (counters 47 and 49)
```

In JSON each counter has `value`, `type_id`, `description`, `meaning`,
`normal`, `worrying`, `support`, `related` (with the `lag` lines) and `ids`.
Only the first 1000 counters are explained. By the source the note that says so
is on stderr in JSON and at the end of stdout in table mode. `--type`,
`--stream` and `--channel` narrow the read. `--stream` takes a stream id and
`--channel` a piece of the channel text; both can be given. `--type 0` lists
the driver's own counters.
Counters worth reading when a stream stalls:

These are system counter ids within type 0. In a pair, the labels follow id
order. Compare changes over the same interval. A negative acknowledgement (NAK)
requests missing data. Status messages advertise receiver progress. Rising
retries, errors or overflows warrant investigation even if traffic still flows.

| Id | Label |
|---|---|
| 5, 6 | NAKs sent, NAKs received |
| 7, 8 | Status Messages sent, received |
| 11 | Retransmits sent |
| 12, 13 | Flow control under runs, over runs |
| 15 | Errors |
| 18 | Sender flow control limits, i.e. back-pressure events |
| 37 | Retransmit Pool Overflow count |

`counters --watch 1` prints again every second and fills the `per s` column
from the second read on. Stop it with Ctrl-C.

The driver's own error and loss logs are separate commands.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" errors --format json
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" loss --format json
```

`errors` gives one line per distinct error with `count`, `first_ms`, `last_ms`
and `message` (the fixture's refused endpoint reads `(-9) unknown host ...`
and a chain of Aeron source locations). `loss` prints nothing when the driver
has seen no loss. Both exit 0 either way, so
read the rows (and, in JSON, look for a `partial` line as for `streams`).

## What is on the stream?

`messages` reads the retained part of a stream's log with no subscription, so
the publisher cannot notice it. Give it the schema. When a stream has several
sessions the command refuses and lists them (`stream 1002 has several sessions
(...): name one with --session`). Take the id from `streams` and pass it to
`messages` and `log`. `jq` prints one id per session, so choose exactly one: a
multi-line `"$sid"` fails.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" streams --format json \
  | jq -r 'select(.stream_id == 1002) | .session_id' | sort -u
sid=ID   # the one id you want from that list
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" \
  --schema sbe/tests/fixtures/schemas/car.xml messages --stream 1002 --session "$sid" --format json
```

The recipes below leave `--session` out because the fixture has one session
per stream.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" \
  --schema sbe/tests/fixtures/schemas/car.xml messages --stream 1002 --format json
```

Each message line has `position`, `stream_id`, `session_id`, `length`, `seen_ms`,
`class`, `message`, `schema`, `reading` (the fields `sbe-inspect
--format json` prints), `decoded` (the one-line form), `guess`,
`interpreted` and `cluster_session`.

Watch for incomplete lines:

- A `{"partial":true,"notes":[...]}` line is not a message. Skip it, and treat
  the sample as incomplete.
- A message longer than 16 KiB is read from its first 16 KiB only. Its line
  then also has `read_bytes`, and when `read_bytes` is below `length` the
  `reading` covers only that start.
- `read_bytes` is not always there. An oversized JSON candidate that is
  rejected as `Unknown` can have `reading` null and no `read_bytes`.
- A `reading` of `{"partial":"output limit reached"}` was cut by the output
  limit (by the source). It is not a message with no fields.

`--format compact` prints the one-line form only. `--format pretty --raw` does
not decode. It prints each message's position, session and size, then up to 256
bytes in hex and ASCII. A stream whose payload no schema describes shows as
`Unknown(1000) 0x0707...` (stream 1001 here).

`--counts` summarises:

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" \
  --schema sbe/tests/fixtures/schemas/car.xml messages --stream 1002 --counts --format json
```

```text
{"avg bytes":108,"count":21,"message":"Car","per s":null}
```

`per s` is always `null` here (`-` in a table), because one read has no rate. What
the driver no longer keeps is not shown, so a small result does not prove that little was
published.

To check the payloads against the schema, pipe the raw form into the
inspector. Both commands must succeed. This is Bash: `PIPESTATUS` is read on
the line after the pipeline, and a reader that stops early would hide a
failure.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" messages --stream 1002 --format raw \
  | sbe-inspect sbe/tests/fixtures/schemas/car.xml --input bin --format compact --strict
echo "${PIPESTATUS[@]}"
```

```text
0 0
```

`0 0` alone is not a pass. The inspector exits 0 on empty input, and by the
source `messages` leaves out a message over 2 MiB with a note on stderr and still
exits 0. Count the messages (`--counts`, or the lines the inspector printed)
against what you expect, and read stderr, before you report the payloads
valid.

`log` shows the frame headers of the stream's log file. A stream that has wrapped
shows only end markers for the cleaned part of a term. Add
`--scan-over-zeroes` to find the frames.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" log --stream 1002 \
  --scan-over-zeroes --dump 16 --format table
```

```text
index      offset  frame length  version  flags      type  term offset      session       stream      term id              reserved  payload
    0        7520           140        0  11000000      1         7520   1051003291         1002    368896727                     0  2900010001000100FA040000DD070141
    0        7680           140        0  11000000      1         7680   1051003291         1002    368896727                     0  2900010001000100FB040000DD070141
```

Before those rows the table prints the log's metadata (term length, MTU,
three tails). In JSON the first line is `{"metadata": ...}` and each later line
is `{"frame": ...}`, except that a cut scan ends with a
`{"partial":true,"notes":[...]}` line (by the source), which is not a frame. A
frame's `note` is null for an ordinary frame. It is set on the end marker where
a walk stopped (the `payload` is then null and the note says why).

Your own `--dump N` limit cuts the payload silently. With `--dump 16` the frames
above are 140 bytes long, yet each shows 16 payload bytes and a null `note`.
Compare the payload's length with `frame length` minus 32 (the header) before
you read a payload as whole. The default is 64 KiB, and only the fixed 8 MiB
ceiling sets a `note`. `--file PATH` reads a copied log file with no driver.

## Is the archive recording?

`recording-lag` reads the archive's driver counters only. No client is added.
Run it twice while the source publishes.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" recording-lag --format json
```

```text
{"archive_id":42,"channel":"aeron:ipc","counter_id":82,"lag":0,"note":null,"recorded":704,"recording_id":1,"session_id":600964709,"source":704,"stream_id":1001}
{"archive_id":42,"channel":"aeron:ipc","counter_id":82,"lag":0,"note":null,"recorded":832,"recording_id":1,"session_id":600964709,"source":832,"stream_id":1001}
```

The second line is the second run. `recorded` rose from 704 to 832 with
`source`, and `lag` is 0, so the recording keeps up.

Compare the same session twice. `source` is the stream position in bytes,
`recorded` the archive position and `lag` the byte gap. Smaller is better. Zero
means caught up at that read. A flat pair alone cannot tell you whether more
data will arrive.

| You see | It means |
|---|---|
| `recorded` flat while `source` rises, or `lag` grows | The recorder is behind or stopped |
| `lag` above 0, `recorded` and `source` both flat | The recording stayed behind during the sample. `health` warns of it. Check the archive process to find out why. |
| `lag` null | No stream to compare with. Read `note`. If that is null too, check that the driver carries the row's `stream_id` and `session_id` (`streams`) |
| No rows, exit 0 | Use `archive-dir` to tell the cases apart. `--format json` prints nothing and `--format table` prints the column header |
| Exit 2 | The driver cannot be read, or the sample was partial |

The rows are the recording-position counters the driver holds when it is read.
The stopped recording observed had no counter left and so no row, but by the
source a stopped recording's counter can still show. A driver with no archive
has none.

On a partial sample the error log or the loss report may be what was cut, not
only the counters. The rows that could be computed print first and stderr names
the cut (the repository's test for it passes). Read that line before you use
the rows, and treat them as incomplete.

By the source the archive's counters have type ids 100 to 117 (114 to 117
belong to persistent subscriptions). `counters --type 100
--explain` shows each recording's position with the archive's other counters
beside it. Worth reading:

Select a family with `--type`. Positions and totals count bytes. Check whether
the position advances under load. High cycle or write times and a rising count
of threshold breaches suggest stalls. Compare active session counts with the
clients, recordings and replays you expect.

| Type id | Name |
|---|---|
| 100 | `rec-pos`, a recording's position |
| 102 | Archive Control Sessions |
| 103 | max cycle time of an archive agent |
| 104 | cycle time threshold exceeded |
| 105 | recorder max write time |
| 106 | recorder total write bytes |
| 111, 112 | recording sessions, replay sessions |

### The catalogue and the files

`archive-dir` reads the archive's directory as files and never writes. It
works while the archive runs and after it stopped. These examples use the
repository's fixture archive.

```sh
ergo-aeron-tools --safe --no-history --archive-dir aeron-tools/tests/archive/fixture \
  archive-dir --format table
```

```text
field               value
catalogue           aeron-tools/tests/archive/fixture/archive.catalog
catalogue version   3.1.0
catalogue capacity  65536
next recording id   3
mark file           aeron-tools/tests/archive/fixture/archive-mark.dat
archive version     3.1.0
pid                 82185
archive id          42
started (UTC)       2026-11-30 23:55:04.908
activity (UTC)      -
control              stream 10
local control       aeron:ipc?term-length=64k stream 10
events               stream 30
aeron dir           aeron

           recording  state            stream      session             start pos              stop pos                 bytes  started (UTC)            stopped (UTC)            source                    channel
                   0  VALID              1001   1411926094                     0                   352                   352  2026-11-30 23:55:05.466  2026-11-30 23:55:05.490  aeron:ipc                 aeron:ipc
                   1  INVALID            1002   1411926095                     0                  3104                  3104  2026-11-30 23:55:05.507  2026-11-30 23:55:05.538  aeron:ipc                 aeron:ipc
                   2  VALID              1003   1411926096                     0                     0                     0  2026-11-30 23:55:05.568  2026-11-30 23:55:05.588  aeron:ipc                 aeron:ipc
```

A pid in the mark file survives a stopped archive. `activity (UTC)` is the last
activity the archive recorded, and an archive that stopped a moment ago still
shows a recent one. Read it twice, a few seconds apart, and call the archive
live only if it advanced. The fixture has none. The catalogue table holds start
and stop positions, and an open recording has no final stop position, so it
cannot show a position that rises. Use `recording-lag` for that.

The subcommands below each exit 0 on the fixture. They print JSON in a pipe and
bare numbers or a table on a terminal. Add `--format json` to get the JSON shown
here:

Here `VALID` is a catalogue state, `1` selects a recording, `capacity` counts
catalogue bytes and `pid` identifies the archive process. `--between MS` sets
the sampling interval in milliseconds. `--limit 2` caps the frame dump. These
values describe the example files.

| Command | Prints with `--format json` |
|---|---|
| `archive-dir describe` | the VALID entries, one JSON object each; `describe 1` one entry in any state; `describe-all` every entry |
| `archive-dir count-entries` | `{"count":2}` |
| `archive-dir capacity` | `{"capacity":65536}` |
| `archive-dir pid` | `{"pid":82185}` |
| `archive-dir errors` | the archive's own error log (nothing on the fixture; a table prints its header) |
| `archive-dir segments` | each segment file, its length and the bytes allocated |
| `archive-dir disk` | bytes per recording and per stream, free space on the volume, and growth between two reads (`--between MS`) |
| `archive-dir dump --limit 2` | each entry, then its first frames; INVALID entries give `skipping data: INVALID` |

An archive that is not there exits 2 (`cannot read .../archive.catalog: No such file or directory`).

`verify` checks the recordings' structure and reports. It marks nothing and
truncates nothing.

```sh
ergo-aeron-tools --safe --no-history --archive-dir aeron-tools/tests/archive/fixture \
  archive-dir verify --format json
```

```text
{"error":false,"message":"(recordingId=0) OK","recording_id":0}
{"error":false,"message":"(recordingId=1) OK (INVALID in the catalogue: Java's verify would mark it VALID)","recording_id":1}
{"error":false,"message":"(recordingId=2) OK","recording_id":2}
```

Exit 0 means no recording had an error finding, provided the command ran to
the end and its output was read to the end. With the stream id of the first
frame of `0-0.rec` overwritten in a copy of the fixture directory (a new
directory, never the archive itself), the same command exits 1:

```text
{"error":true,"message":"(recordingId=0, file=.../0-0.rec) ERR: fragment termOffset=0 (expected=0), termId=697683711 (expected=697683711), streamId=999 (expected=1001)","recording_id":0}
```

Exit 1 means at least one finding has `"error":true`. A closed pipe can stop
`verify` before the later recordings and give exit 0. On that copy it exits 1
alone and 0 into a reader that had already closed. Test the status of `verify`
itself.

`verify 1` checks one recording only (exit 0 on the same copy). Exit 2 means
the verification could not finish or could not do what was asked (a catalogue
that cannot be read, a recording id that is not there). Findings printed before
it, for the earlier recordings, are an incomplete result: do not report them as
a pass. `--all-segments` checks every segment file and not only the last.

On a running archive `verify` also reports a recording that is still open, as
`(recordingId=1) OK (stop position -1 in the catalogue, the data ends at 3584: Java's verify would write 3584)`.

### Ask the archive itself

> **Live operation. Get permission first.**
>
> `recordings`, `recording` and `replay` attach an Aeron client to the live
> driver and archive. `replay` makes the archive read its storage and publish
> a stream to the tool. `--safe` refuses all three, and `k8s` and `--embedded`, with exit 2:
> `safe mode is on: recordings (they need a client on the live archive) is off`
> followed by why safe mode is on. Once the person who owns the system has
> allowed it and safe mode is off, each of these three prints on stderr
> `CLIENT: attaching a client to ...` before it connects, naming the live
> driver, or the tool's own driver when `--embedded` has a separate
> `--aeron-dir`. Other lines (a schema diagnostic, say) can come before it, and
> `--embedded` prints an `EMBEDDED:` line as well. For an
> archive with `aeron:ipc` control, use the archive's own driver directory.

```sh
ergo-aeron-tools --no-history --aeron-dir "$AERON_DIR" --control aeron:ipc \
  recordings --from 1 --count 1 --format json
ergo-aeron-tools --no-history --aeron-dir "$AERON_DIR" --control aeron:ipc \
  recording 1 --format json
```

`recordings` lists descriptors (`--channel` with `--stream` filters; `--count 1`
adds `1 more not shown (--count 1 cut the list); the next is recording 2: --from 2`
on stderr). `recording 1` printed, on an archive that was still recording:

```text
{"lag":{"archive_id":42,"channel":"aeron:ipc","counter_id":82,"lag":0,"note":null,"recorded":3328,"recording_id":1,"session_id":600964709,"source":3328,"stream_id":1001},"positions":{"max_recorded":3328,"recording":3328,"start":0,"stop":-1},"recording":{...}}
```

`stop` is -1 while the recording is open. A recording that does not exist
exits 2 with `the archive has no recording 99`.

`replay` starts at a frame boundary. Use a bounded request.

```sh
ergo-aeron-tools --no-history --aeron-dir "$AERON_DIR" --control aeron:ipc \
  replay 1 --from 64 --length 256 --format compact
```

It prints the messages (the `Hello World` payloads of the sample publisher, as
`14 bytes  48 65 6c ...`), exit 0. `--from 65` exits 2: `requested replay start
position=65 is not a multiple of FRAME_ALIGNMENT (32) for recording 1`.

## Is the cluster healthy?

The tools read a cluster's counters. They have no command that lists the
members or opens a session, so they cannot tell you which members exist or
whether a client can connect. Run the counters against each member's driver
and compare.

```sh
ergo-aeron-tools --safe --no-history --aeron-dir "$AERON_DIR" counters --type 201 --explain
```

```text
id  type  value  per s  since mark  label
70   201      2      -           -  cluster 0 by 22 | Cluster node role - clusterId=0

counter 70: Cluster node role - clusterId=0
  counter            cluster node role (documented)
  what               The cluster node role.
  meaning            The current state, stored as a code. The decoded name is shown beside the value.
  value is           LEADER
  normal             LEADER on exactly one member, FOLLOWER on the others.
  worrying           CANDIDATE that does not end, or two members that both say LEADER.
  ...
    cluster          cluster 0: role LEADER, election state CLOSED, module state ACTIVE, commit position 96, leadership term 0
  . cluster counter  consensus module errors counter 65 = 0
  ...
```

(Output of a one-member cluster with no connected client, shortened.) The
`cluster` line sums up the node. In JSON, `value_text` holds the decoded name (`LEADER`) and
`ids.cluster_id` the cluster. The table below comes from the counter
documentation in the tool's source, checked against that one-member run; no
run covered a cluster of several members.

Select the family with `--type`. Type 202 at 1 means neutral (ready for a
command). Commit position counts bytes agreed by the cluster. The term id labels
a period of leadership. Election counts and term ids can change on a healthy
cluster. Look for new errors and timeouts.

| Type id | Counter | Values on the healthy node |
|---|---|---|
| 200 | consensus module state | 1, `ACTIVE` |
| 201 | node role | 2, `LEADER` (the tool's tables name 0 `FOLLOWER` and 1 `CANDIDATE`) |
| 202 | cluster control toggle | 1 |
| 203 | commit position | rises while clients send; members agree within a short delay |
| 207 | election state | 17, `CLOSED` once a leader is established |
| 212 | consensus module errors | 0 |
| 213 | clients timed out | 0 |
| 215 | clustered service errors | 0 |
| 238 | election count | 1 |
| 239 | leadership term id | 0 |

Read the same ids on every member. A healthy cluster has one `LEADER` and the
rest `FOLLOWER`, the same `239` everywhere, a `203` that rises while clients
send, and zero in the error counters. Members are read one after another while
the leader goes on committing, so two reads of `203` rarely match exactly and a
small gap alone is normal. Read each member several times. Trouble is a gap that
keeps growing or stays far beyond a short delay, a `203` that stays flat while
clients send, a `CANDIDATE` role that does not end, or two leaders.

A driver with no cluster counters prints no row for `--type 201` and exits 0
(`--format table` still prints the column header).

## Exit codes

Read the exit status for the command in the first column. A dash means no
separate outcome here. Check standard error for incomplete reads even on
success. `--safe` refuses archive client operations.

| Command | 0 | 1 | 2 |
|---|---|---|---|
| `sbe-inspect` | done, also with no input, also with `--strict` and nothing to read | `--strict` and some input was not recognised | schema does not load, no schema loaded, bad arguments |
| `health` | `OK` or `WARN` | `ALARM` | driver cannot be read |
| `driver`, `streams`, `counters`, `errors`, `loss`, `messages`, `log --stream` | printed, also for a partial read (see the `partial` line and stderr) | the driver is gone: its heartbeat is cleared or expired (the rows are still printed) | the driver's directory cannot be read |
| `recording-lag` | printed, also with no rows | the driver is gone | driver cannot be read, or a partial sample (the rows printed are incomplete evidence) |
| `archive-dir verify` | no error finding, if all the output was read | at least one error finding | could not finish or do what was asked (catalogue unreadable, no such recording, no `--archive-dir`): findings already printed are incomplete |
| `recordings`, `recording`, `replay` | printed | - | `--safe`, no such recording, bad position |

A closed output pipe can give exit 0 from `archive-dir verify` and
`sbe-inspect --strict` (measured), and by the source from `health` and the
other Aeron commands that print (a dead driver's 1 included), but not from
`driver terminate`. Read the whole output.

Read stderr even on exit 0. A `partial data` line means rows can be missing;
`text over 160 characters ends in …` means only that a table shortened a long
label or channel, which `--format json` prints whole.

Report what you established, and what you could not:

```text
Driver:      health verdict, heartbeat age against the liveness timeout
Streams:     stream, session, headroom, slowest backlog
Errors/loss: new rows or old ones
Archive:     recording id, recorded, lag, two samples
Cluster:     role, election state, commit position, leadership term
SBE:         schema file, template, class, complete
Unknown:     members not listed, rows missing, stderr warnings
```
