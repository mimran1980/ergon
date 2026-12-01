# Live messages

The Messages tab shows one stream's messages as they are published, decoded
with the SBE schemas you give, with no codec compiled for them. It reads the
stream's log file and never subscribes, so the publisher cannot be slowed by
it ([why](passive-tap.md)). Embedded mode is the exception: it joins a stream
named by its channel as a guarded receiver ([Attached or embedded](modes.md)). Decoding is
[`ergo-sbe-inspect`](../inspect/overview.md): each message is read as one
payload, and its match class (`Exact`, `TemplateOnly`, `Inferred`) says how
sure the reading is.

Here `ergo-aeron` stands for `cargo run -p ergo-aeron-tools --bin ergo-aeron --`
([why](overview.md)).

## Choosing a stream and schemas

`--schema` names a schema file, a directory of `*.xml` files, or (feature
`http`) an HTTPS URL; repeat it for more. Schemas load before the screen
opens. Without one, messages are shown as bytes.

```sh
ergo-aeron --aeron-dir /dev/shm/aeron --schema schemas/ --stream 1001
```

`--stream N` (and `--session S` when the stream has several sessions) opens
the screen on that stream's Messages tab. Or pick one on the Streams tab:
select its row and press `w` (or `F4`). A publication on this driver is read
in preference to an image of the same session. The tab starts with what the
driver still keeps of the stream, then follows it.

The example driver of the [overview](overview.md) carries a car-schema
message every 20 ms on stream 1002:

```sh
cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron
ergo-aeron --aeron-dir target/fixture-aeron --schema sbe/tests/fixtures/schemas/car.xml --stream 1002
```

## The screen

```text
{{#include ../../../aeron-tools/tests/book/screen-messages.txt}}
```

Under the tabs, a line says what is tapped, how many messages were read, and
what was lost: bytes `skipped` because the driver had already cleaned them,
messages `dropped` because the screen fell behind its reader or they fell off
the list (it keeps the newest 5000), and fragmented messages `cut` by a skip.
Each row is one message: its stream position, when the tap read it, its
length, match class, message name and the one-line reading. Under the list,
the count, rate and average size per message type; `?` is anything no schema
reads.

The selection follows the newest message until you move it; then it stays on
its message while new ones arrive.

## Filter, pause and the preview

`/` filters the list as on every tab: the typed characters must appear in a
row in order, and the list stays in time order. Space pauses the list (the
tap goes on reading; resume shows what arrived).

Enter opens the selected message's preview beside the list: its position and
size, then the message indented, one field per line. While it is open, the
movement keys scroll it, and `/` searches it with a regular expression
(lower case ignores case, as the filter does); every match is marked, the
current one reversed, and `n` and `N` move between them. Esc while typing
the pattern clears it; otherwise Esc closes the preview. No key changes the
text.

## In a pipe

`ergo-aeron messages` prints the same messages and exits, or follows with
`--follow` ([In scripts and pipes](cli.md#messages)):

```text
{{#include ../../../aeron-tools/tests/book/messages.txt}}
```
