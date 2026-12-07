# Live messages

The Messages tab shows one stream's messages as they are published, decoded
with the SBE schemas you give, with no codec compiled for them. It reads the
stream's log file and never subscribes, so the publisher cannot be slowed by
it ([why](passive-tap.md)). Embedded mode is the exception: it joins a stream
named by its channel as a guarded receiver ([Attached or embedded](modes.md)). Decoding is
[`ergo-sbe-inspect`](../inspect/overview.md): each message is read as one
payload. A row is decoded only when the header's schema id and template id
both match a loaded schema and the reading uses every byte ([Unknown
messages](#unknown-messages)).

`ergo-aeron` is the installed binary ([Install](overview.md#install)).

## Choosing a stream and schemas

`--schema` names a schema file, a directory of `*.xml` files, or (feature
`http`) an HTTPS URL; repeat it for more. Schemas load before the screen
opens. Without one, messages other than Aeron's own (below) are shown as
bytes.

```sh
ergo-aeron --aeron-dir /dev/shm/aeron --schema schemas/ --stream 1001
```

`--stream N` (and `--session S` when the stream has several sessions) opens
the screen on that stream's Messages tab. Or pick one on the Streams tab:
select its row and press `w` (or `F4`). A publication on this driver is read
in preference to an image of the same session. The tab starts with what the
driver still keeps of the stream, then follows it.

On the Messages tab itself, `w` (with no preview open) lists the driver's
streams with their channel's alias and publisher and subscriber clients: type
to filter, `Enter` taps the selected one, `Esc` closes. A second line under
the tap's names its clients, such as
`1002 (orders)  pub 7 md-writer | subs 9 recorder, 3`: each client's id, with
its name when it gave one.

The example driver of the [overview](overview.md) carries a car-schema
message every 20 ms on stream 1002:

```sh
cargo run -p ergo-aeron-tools --example fixture_driver -- target/fixture-aeron
ergo-aeron --aeron-dir target/fixture-aeron --schema sbe/tests/fixtures/schemas/car.xml --stream 1002
```

## Aeron's own messages

The Aeron Archive, Cluster and Cluster mark file schemas of Aeron 1.54.3 are
built in, so an archive's control requests, responses and recording events
and a cluster's messages show by name with no `--schema`, and without a JDK.

| Rule | Effect |
|---|---|
| a built-in schema reads a message only when its header has that schema's id and a template it has, `Exact` | your own bytes are never guessed at as Aeron's |
| a `--schema` file with the same schema id (101, 110 or 111) | yours wins for that whole id |
| a message behind a cluster `SessionMessageHeader` | the header is read built in, the message inside with your schema, and the row is named after your message |
| `--no-builtin-schemas` | off |

A line named this way starts `[built-in io.aeron.archive.codecs]`, the
preview says which schema named the message, and the JSON has `schema`
(`package`, `id`, `version`, `builtin`) and `cluster_session`. The schemas
are loaded once at start.

## Schemas without a flag

With no `--schema`, the `*.xml` files in the directory that `ERGON_SCHEMA_DIR`
names, and in its `aeron/` directory, are the schemas; an explicit `--schema`
wins and the variable is then not read. The screen says where they came from on
the Messages tab's status line, and `messages` says it on standard error:

```text
schemas: /usr/local/share/ergon/schemas from ERGON_SCHEMA_DIR, 7 files
```

The directory is read with bounds: at most 64 files, each at most 4 MiB and
all together at most 8 MiB of text (a small part of the DaemonSet's 256 MiB
limit, since parsing takes many times the size of the text), from those two
directories only, from at most 4096 entries in each (more is a warning),
hidden entries skipped (a Kubernetes ConfigMap volume keeps a second copy under
`..data`). A file over a limit is skipped with a warning naming the limit. Each
file is read once, through a reader that stops at the limit, as a file and
never as a URL; a schema is one file, so an `xi:include` in it is not
followed. Links are followed, since a ConfigMap volume is made of them; only
regular files are read. A directory that cannot be read, or holds no usable
file, is one warning on standard error (and on the status line) and the run
goes on with no schemas; a file that does not load is skipped with a warning,
and the count in the line above is of the files that loaded. When the
directory gives no schema, the history's schemas for the stream are offered as
if the variable were not set. The Kubernetes DaemonSet sets
`ERGON_SCHEMA_DIR=/schemas` for the `ergo-aeron-schemas` ConfigMap.

## Unknown messages

A message is decoded, and its fields shown, only when all of these hold:

- the header's schema id is that of a loaded schema, and its template id is
  one that schema has (match class `Exact`);
- the reading was not cut short (a message over 16 KiB is the one exception:
  its end is not read, so its header alone names it, the row says `[first N
  bytes read]`, and the preview reads the same start, so both agree);
- the reading uses every byte of the message, unless the header's `version`
  is above the loaded schema's: a newer writer may append groups and var
  data after the ones the loaded version knows (SBE allows it), so the message
  is still named, and the line and the preview say `N bytes after the fields
  version V knows`. The fields shown are those of the loaded version.

Anything else is an unknown message: class `Unknown`, message `?`, and a line
that says what was on the wire and why it was not read:

```text
unknown message (schema id 9 template 2, 85 bytes): no loaded schema has id 9; loaded schema ids: 111 | 85 bytes  30 00 02 00 ...
```

A header that carries a loaded template id with another schema id, bytes left
over after the reading, or a bare body with no header gives no field values,
however well a guess would fit: the fields of a wrong schema read as a real
message are made up. The preview adds the best guess, marked `GUESS ONLY, not
a decode`, with the schema, version and message it would have been and how
many bytes it used, and the JSON puts it under `guess` (`reading` is null).
A decoded message's preview says which schema named it, by id and version.
The loaded ids are those of `--schema` and of the built-in Aeron schemas.

## The screen

```text
{{#include ../../../aeron-tools/tests/book/screen-messages.txt}}
```

Under the tabs, a line says what is tapped, how many messages were read, and
what was lost: bytes `skipped` because the driver had already cleaned them
(through the embedded receiver: because its driver never received them),
messages `dropped` because the screen fell behind its reader or they fell off
the list (it keeps the newest 5000, in at most 3 MiB of messages and text, which
is about 1,000 messages with the meanings on; the newest is kept whatever its
size), and fragmented messages `cut` by a skip. A
message over 2 MiB is never held: it is counted as `cut`. A message is read
from its first 16 KiB for its row, class and name, and its preview from its
first 32 KiB (and says so). A listed message keeps at most 64 KiB of its
one-line reading, and drops its interpretations if they are larger than
that. [Memory](#memory) adds it all up.
Each row is one message: its stream position, when the tap read it, its
length, match class, message name and the one-line reading. Under the list,
the count, rate and average size per message type; `?` is anything no schema
reads.

The selection follows the newest message until you move it; then it stays on
its message while new ones arrive.

## Filter, pause and the preview

`/` filters the list as on every tab, with a regular expression over the
whole row (every column, the decoded line in full, nested messages and the
meanings shown included). Lower case ignores case; a capital makes it exact.
So `1796343325338615000` keeps only rows where those digits stand together.
A pattern that is not a regular expression yet (`123.4(` while typing) is
matched as written, and the filter line says so. The matched text is
marked, and the list stays in time order. Space pauses the list (the tap
goes on reading; resume shows what arrived).

Enter opens the selected message's preview beside the list: its position and
size, then the message indented, one field per line. While it is open, the
movement keys scroll it, and `/` searches it with a regular expression
(lower case ignores case, as the filter does); every match is marked, the
current one reversed, and `n` and `N` move between them. The search stops at
its first 10000 matches, and the title then reads `of 10000+`. `z` shows the
preview full screen, the list hidden and long lines wrapped, and `z` again
or Esc brings the list back. `y` copies the preview, as plain text, to the
clipboard ([Copy and select](cli.md#copy-and-select)). Esc while typing the
pattern clears it; otherwise Esc closes the preview. No key changes the
text.

The list line and the preview are coloured by what each part is: field
names cyan, strings and enum names green, what a value means bold, `null`
and `absent` dim, numbers in the terminal's own colour. Without colour
(`NO_COLOR`, `--color never`) only the bold and dim stay. The command line's
output is never coloured this way.

## Memory

`ergo-aeron` must never be what runs a pod out of memory, so every place that
holds message bytes has a bound, and the bounds add up to at most 64 MiB
(checked when the crate is built, and by tests that fill every list):

| Where | Bound |
|---|---|
| one message, reassembled, queued or listed | 2 MiB; a longer one is `cut`, never held (see below) |
| fragments waiting to become messages | 8 MiB per feed, over all sessions, by the room they take; past it the message that has waited longest is `cut` |
| what a reader thread queues for the screen | 2 MiB per feed, plus the batch that crosses it |
| a message list (Messages and Payload tab) | 3 MiB plus the newest message; a pause holds a second copy of the list as it was |
| reading a message for its row | what its first 16 KiB make, 4 MiB at most |
| a preview | the first 32 KiB of the message, and 4 MiB of text at most |
| the Streams detail's last message | 2 MiB: the fragments a look back gathers (at most the 1 MiB it reads) and the message joined from them, on the screen's thread |
| what `messages` and `recording replay` print from one batch | decoded 256 messages or about 64 KiB of input at a time, and printed before the next |

Aeron allows a message of an eighth of the publication's term length, at most
16 MiB: 2 MiB on the default 16 MiB term of a UDP publication, 8 MiB on the
default 64 MiB term of an IPC one, and up to 16 MiB with larger terms. The
2 MiB bound is the UDP default, so a legal message above it (IPC defaults, or
larger terms) is cut and counted, never read.

`ergo-aeron messages` and `log` print each message and keep none of it, but
they too reassemble no message over 2 MiB: it is not printed, and standard
error says so (`1 message over 2 MiB cut`), apart from the fragmented messages a
skip cut. Every command reads a message
longer than 16 KiB from its start for its row and its JSON (`read_bytes` in the
JSON, and `[first 16384 bytes read]` after the row's text say so).

## What the values mean

A decoded number says what is on the wire: `ts: 1764547200000000000`. The
terminal UI, and the command line with `--interpret`, also say what it
means: `ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns,
name?)`. The brackets say how it was worked out: `converter` (one of yours),
`schema` (what the schema declares), `name?` (the field's name) or `range?`
(the value alone). A `?` marks a guess.

The rules, and the first that matches wins:

| Order | Rule | Example |
|---|---|---|
| 1 | a converter you registered | every field of type `Price` |
| 2 | a scale the schema declares | a decimal composite; a field whose attribute names its exponent |
| 3 | the rest of the schema | `semanticType="UTCTimestamp"`, a type named `Price`, "price in 1e-8" |
| 4 | the field's name | `ts`, `tradePrice`, `orderQty`, `spreadBps`, `fillPct` |
| 5 | the value | a plain integer between 2000-01-01 and 2030-12-31 |

A count or an id is never read as a date (`orderId`, `timestampCount`,
`size`), and a null sentinel (`i64::MIN`, `u64::MAX`, the schema's null
value) is never interpreted. Nothing is clamped or rounded to fit: a
timestamp past what an `i64` of milliseconds holds stays raw, a scaled
`float` keeps all its digits, and a description gives a scale only as
`1e-8`, `10^-8` or `scale 8`, within ±18.

### Decimals

A composite of exactly two members, a whole number named `mantissa` and one
named `exponent` (value = mantissa × 10^exponent) or `scale`
(× 10^-scale), is one decimal. The exponent may be on the wire or a constant
in the schema.
The meaning is shown on the mantissa, so the raw parts stay in sight:

```text
price: { mantissa: 12345 -> 123.45 (1e-2, schema), exponent: -2 }
```

A field may name the field that holds its exponent instead, with an
attribute of a namespace of your own whose local name is `exponent` or
`scale` (the prefix does not matter):

```text
<messageSchema ... xmlns:q="urn:example:quote">
  ...
  <field name="last" id="4" type="int64" q:exponent="lastExp"/>
  <field name="lastExp" id="5" type="int8"/>
```

The named field is looked up in the same group entry (or composite) first,
then outwards to the message root. The code generator and the XSD check
accept such attributes. An exponent that is missing, null or outside ±18
leaves the value raw: it is never guessed.

### Messages inside messages

A message read inside another's var data (the sample's `AppMessage`, whose
`payload` holds a `Trade` or an `L2Book`) is interpreted too, at any depth.
Its paths start with the data field's and a `/`: `payload/exchangeTimestamp`,
`payload/bids[0].price.mantissa`. A framed record inside var data adds its
index (`payload/0/ts`), and a message read after the first adds `+/`.

Without `--interpret`, and with no converters file named, the command line's
values are as they are on the wire, byte for byte as before.

In the terminal UI the meanings are shown from the start; `i` hides them and
shows them again. The message's preview says how each value was worked out:

```text
  ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)
```

The JSON of a message carries the same, under `interpreted`: the raw value
and what it means, by the field's path in the message.

```json
{
  "interpreted": {
    "ts": {
      "raw": 1764547200000000000,
      "interpreted": {
        "value": "2025-12-01 00:00:00.000000000 UTC",
        "kind": "timestamp",
        "how": "name",
        "unit": "ns"
      }
    }
  }
}
```

### Your own converters

A program of your own compiles its converters in, with the builder API of
`ergo_aeron_tools::interpret`:

```text
Interpreter::builder()
    .convert_type("Price", scaled(-8))       // every field of type Price
    .convert_field("Trade", "ts", epoch_ns()) // one field of one message
    .convert_name_suffix("_bps", bps())       // every field whose name ends so
    .build()
```

A converters file says the same, in TOML. `--converters FILE` (or the
environment variable `ERGO_AERON_CONVERTERS`) reads it, and asks for the
interpretation too:

```toml
[[rule]]
type = "Price"
converter = "scaled"
exponent = -8

[[rule]]
message = "Trade"
field = "ts"
converter = "epoch"
unit = "ns"

[[rule]]
suffix = "_bps"
converter = "bps"
```

The built-in converters are `epoch` (`s`, `ms`, `us`, `ns`), `scaled` (an
exponent), `plain` (decimal places), `enum`, `flags`, `bps`, `percent`,
`hex`, `duration` and `ipv4`. A rule that does not make sense is refused
with the file, the line and the field, and a file that cannot be read is
refused with its path: neither is ignored.

## In a pipe

`ergo-aeron messages` prints the same messages and exits, or follows with
`--follow` ([In scripts and pipes](cli.md#messages)):

```text
{{#include ../../../aeron-tools/tests/book/messages.txt}}
```
