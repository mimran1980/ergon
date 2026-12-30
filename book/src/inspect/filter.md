# The `sbe-inspect` filter

`sbe-inspect` decodes the SBE messages in its input with the schemas you name, and
passes everything else through, byte for byte. Put it in any pipeline: only what it
recognises changes.

```sh
sbe-inspect schemas/ < capture.bin           # a binary capture
grep payload app.log | sbe-inspect schemas/  # hex or base64 inside log lines
```

## Install

Each [release](https://github.com/mimran1980/ergon/releases) has ready-built
binaries for Linux (x86_64 and arm64) and macOS (arm64), with the `http`
feature, so they take `https://` schema URLs. Copy and run:

```sh
t=$(uname -m | sed s/arm64/aarch64/)-$(uname -s | sed 's/Darwin/apple-darwin/;s/Linux/unknown-linux-gnu/')
f=sbe-inspect-$t.tar.gz
u=https://github.com/mimran1980/ergon/releases/latest/download/$f
curl -fsSL --remote-name-all "$u" "$u.sha256" && { sha256sum -c "$f.sha256" || shasum -a 256 -c "$f.sha256"; } && tar -xzf "$f" sbe-inspect
./sbe-inspect --help
```

On Linux the binary needs glibc 2.28 or newer, OpenSSL 3 (`libssl.so.3`) and
the system's CA certificates: Debian 12, Ubuntu 22.04, RHEL 9 or newer, or
RHEL 8 with EPEL.
`cargo binstall ergo-sbe-inspect` fetches the same binary.

The release also has a `.deb` and an `.rpm`, named like the archive, which
install these with it:

```sh
sudo apt-get install ./sbe-inspect-x86_64-unknown-linux-gnu.deb   # Debian, Ubuntu
sudo dnf install ./sbe-inspect-x86_64-unknown-linux-gnu.rpm       # Fedora, RHEL family
```

Or build it (Rust 1.99 or newer):

```sh
cargo install ergo-sbe-inspect                   # schema files and directories
cargo install ergo-sbe-inspect --features http   # also https:// schema URLs
cargo install --path sbe/inspect                 # from a checkout of the repository
```

The `http` feature uses the platform's TLS and certificate store; on Linux it
needs the OpenSSL headers to build.

```text
{{#include ../../../sbe/inspect/tests/book/filter-help.txt}}
```

## Binary input

A capture of length-prefixed records, two car messages around a record that
is not SBE, decoded with the car schema. The paths are in a checkout of the repository. The bytes
passed through include NULs, so the output goes through `cat -v`:

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --format compact \
  < sbe/inspect/tests/book/filter-capture.bin | cat -v
```

```text
{{#include ../../../sbe/inspect/tests/book/filter-capture.out.txt}}
```

The framing (a little-endian `u32` length before each record) was detected
and each car printed on its own line. The middle record, its length
(`^R^@^@^@`, 18) and its 18 bytes, came out exactly as it went in, so the
second car's line starts straight after it. Nothing is dropped and nothing
is changed: input with no SBE in it comes out identical, which the tests
check byte for byte.

For binary input, `Exact` matches both schema and message ids. `TemplateOnly`
matches the message id alone. `Inferred` tries a body without a usable header. A
complete walk reached the end of the message. Only the first row permits the
filter to replace bytes in a pipe.

| Input | Written to a pipe or file | Shown on a terminal |
|---|---|---|
| Recognised: an `Exact`, complete message (or a run of them) that explains every byte of its record, and whose decoded text shows every byte the walk read | The decoded text in `--format` | The same |
| Anything else: `TemplateOnly` and `Inferred` guesses, text, unknown bytes, a record cut short, a message whose block holds bytes no decoded field shows (a writer whose block is longer than the schema's, or an older writer with bytes under fields newer than its version, zeros included) | The input bytes, unchanged | The reading: labelled guesses, text or hex, every control character escaped |

A message of a newer schema version is the usual case of such extra bytes. When
it comes out unchanged, one line on standard error at the end of the input says how
many there were and their version on the wire. Load the newer schema to decode them.

`--format` defaults to `pretty` on a terminal and `compact` elsewhere; `json`
writes one object per message. Zero padding counts as recognised, and is
printed as `Padding(n)`, only where the framing explains it: between two
recognised records, or after a recognised message in Aeron frames (the term's
unwritten tail, however long). Zeros anywhere else, such as after a single
message or among unknown bytes, come out unchanged. Zero-filled Aeron padding
frames and alignment are framing, like a length prefix, and print nothing;
Aeron alignment bytes or padding-frame bodies that are not zero come out
unchanged.

"Every byte the walk read" has two exceptions, both the format rather than
data: the message header's four standard fields, which `compact` reduces to
the message name and match class (`pretty` and `json` print them), and
padding the schema itself declares (a gap left by explicit `offset`s, or a
`blockLength` longer than the fields), which the generated decoders do not
show either. A header or group dimension with any other member (an SBE 2.0
`numGroups`, say) is read but shown by no output, so such a message passes
through unchanged.

`--framing` fixes the framing instead of detecting it, by the name the
framing is printed with ([Framing detection](framing.md)): `--framing
aeron-frame` for a term buffer or an archive segment, `--framing
'length-prefix u32 little-endian payload-only'` for the capture above.

A message read from an Aeron frame, in binary input or in a log line, also
carries the frame header's ids with `--format json`, such as
`"frame":{"session_id":7,"stream_id":1001,"term_id":0,"term_offset":0}`. A
reassembled message has those of its first fragment. `compact` and `pretty`
do not show them.

## Streaming

The filter reads its input as it arrives and flushes whenever it writes:

- A recognised record is written as soon as it is complete.
- An incomplete record waits for more input; at the end of the input it is
  written as it stands.
- In a framing whose own structure marks every record (a length prefix, a
  SOFH, Aeron frames, a skipped header before one of those), a record that is
  not recognised is written once a later record is. Bytes only content marks
  (`scan`, `back-to-back`, a single payload) wait for the end of the input.
- So the output mostly does not depend on how the input arrived in reads:
  the tests cut streams in every framing at every byte and compare. Known
  exceptions, where a prefix is explained by a framing that the whole input
  is not, so the whole input is `scan`ned instead:
  - a skipped leading header followed by a record that is not SBE;
  - length-prefixed records followed by zeros;
  - Aeron frames followed by zeros and then bytes that are not zero (with
    `--framing aeron-frame`, the whole input is then not recognised at all).

  The same messages are decoded either way; what differs is whether the
  framing bytes (length prefixes, frame headers) come out raw or hidden,
  and whether the zeros print as `Padding(n)`.
- Nothing waits beyond `--max-buffer` bytes (4 MiB by default): past it, what
  is held is written as it stands. Such a flush can write raw what a larger
  buffer would decode (a record longer than the buffer, zeros between two
  recognised records). The one case the other way: zeros after Aeron frames
  are printed as the term's tail up to the flush, even if bytes that are not
  zero follow later, which a larger buffer would write raw. With a small
  buffer, where the reads fall can also decide whether a message held at a
  flush is decoded or written raw, and where the `Padding(n)` lines of a long
  Aeron tail break.

## Log lines

With `--input lines`, or by default when the input's first line (within its
first 4 KiB, or the whole input when it has no newline) is text with at least
one character that is not white space, the filter reads lines; the choice is made on that line alone. So binary input
whose first byte is a newline (a length of 10) stays binary; one whose first
bytes happen to be printable characters and a newline (a little-endian length
such as 0x0A41 or 0x0A4141) reads as log lines, unless `--input bin` is
given. Each run of hex digits (optionally after
`0x`) or of standard base64 that decodes to a recognised message is replaced
in place; the rest of the line, and every run that does not decode, stays
byte for byte as it was. A pasted `xxd`, `hexdump -C` or spaced hex dump is
not decoded: when nothing else in the input was, a line on stderr says so. A log with the car message as hex and as base64:

```text
{{#include ../../../sbe/inspect/tests/book/filter-log.txt}}
```

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml < sbe/inspect/tests/book/filter-log.txt
```

```text
{{#include ../../../sbe/inspect/tests/book/filter-log.out.txt}}
```

A decoded run stays on its line: `pretty` is written as `compact`, `json` as
one line, and several messages in one run are joined by ` | `. A run must
decode to at least 8 bytes, one message header, and every byte of it must be
recognised: a run holding a message and zeros before or after it stays as it
is. Line endings, a missing last
newline and bytes that are not UTF-8 are kept; on a terminal, control
characters in the line are escaped too. A text with no message in it comes out
unchanged: the tests run the repository's changelog through every fixture
schema.

## Exit status and `--strict`

Use `--strict` to detect unrecognised input. Check the process status after
reading all output. Even a successful strict run can contain values outside
their declared range. An input or output (I/O) failure is a separate error.

| Exit | When |
|---|---|
| 0 | Done, even when nothing was decoded; also when a write fails because the reader closed the pipe (`\| head` on large output); a run that finished writing first keeps its own status |
| 1 | `--strict`, and some input was not recognised: bytes in binary input, lines with nothing decoded in log lines |
| 2 | Bad arguments, a schema that does not load, or an I/O error |

Diagnostics go to standard error only: files skipped in a schema directory,
and the count `--strict` found. On the capture above, `--strict` exits 1 and
writes:

```sh
sbe-inspect sbe/tests/fixtures/schemas/car.xml --strict \
  < sbe/inspect/tests/book/filter-capture.bin > /dev/null
```

```text
{{#include ../../../sbe/inspect/tests/book/filter-capture.strict.txt}}
```

The 22 bytes are the middle record and its length.

In a pipe the unrecognised bytes are written to standard output as they came,
whatever `--format` says, so check the exit status before parsing the output as
JSON. [Debugging with the command line](../debugging.md#what-a-bad-frame-looks-like)
shows what a terminal prints for a truncated frame.

## Schema directories and lenient loading

```sh
sbe-inspect --schema-dir schemas --recursive --glob '*-sbe.xml' --lenient < capture.bin
```

`--schema-dir` scans one level by default. `--recursive` descends into
subdirectories. `--glob` matches the basename with `*` for any number of
characters and `?` for one character. The default matches the `.xml` extension
case-insensitively. Valid XML whose root local name differs from
`messageSchema` is silently skipped. The tool reports loaded and rejected
files on stderr in path order.

The scan requires regular, self-contained files. It follows a child symlink only
while its target stays inside the scanned directory, as in a Kubernetes
`ConfigMap` mount. The one linked directory it enters is a mount's own subfolder
(a link into `..data`, made for `items` paths). It caps traversal at 16 levels
and 4,096 entries. XML discovery reads at most 4 MiB per file and 32 MiB across
the scan. Files with a `messageSchema` root count toward a separate limit of
64 schemas and 8 MiB of schema text. Each schema has its own 8 MiB estimated type expansion budget
and limits on XML nodes and nesting. Exceeding the depth or entry limit
rejects the scan. An invalid or oversized candidate stops a strict scan.
At the 65th SBE schema, strict mode fails and lenient mode reports the limit
and keeps the schemas it loaded. Use `--glob` to narrow the scan.

Add `--lenient` to continue past a rejected file and to recover the duplicates
listed below.
Each skipped declaration produces one warning identifying the definition kept.
An explicitly named local file uses the same loader in both modes, including
for files that use includes. Lenient recovery applies to self-contained schemas.

- A duplicate fixed-field name with a different ID in the same message or
  group keeps the first name. The later field's wire slot still counts toward
  the block layout.
- Equivalent duplicate fixed fields with the same name and ID can share an
  explicit offset or declare a constant, so the first declaration is kept.
- Equivalent declarations of a message template ID or named SBE type keep
  the first. Template names may differ.

Conflicting templates or named types, duplicate group or data names, and other
layout or validation errors reject the whole file. `--strict` is independent
and controls the exit status when input bytes are unrecognised.

## Schemas from a URL

With the `http` feature, a schema argument may be an `https://` URL. Schemas
are fetched before any input is read, never while decoding.

Use HTTPS (an encrypted web request) for remote files. `--allow-http` permits an
unencrypted request. Use `--offline` for an existing local copy. MiB is a binary
unit of size, `s` means seconds and redirects count changes of destination. A
DTD declares XML document types and can define entities.

| Rule | Detail |
|---|---|
| HTTPS only | An `http://` URL, or a redirect to one, is refused unless `--allow-http` is given; that holds for the cache too |
| Size | At most 4 MiB |
| Time | 10 s for the whole request, redirects included |
| Redirects | At most 3 |
| Self-contained | A schema that includes other files is refused: an include would be read from this machine |
| DTDs | Refused by the XML parser, so an entity bomb fails cleanly |
| Cache | One file per URL (a hash, with the URL beside it to rule out a collision) under `$XDG_CACHE_HOME/sbe-inspect`, else `~/.cache/sbe-inspect`; read back with the same checks |
| Offline | `--offline` reads the cache only and never connects |
| Certificates | The platform's store: Security.framework on macOS, OpenSSL's default paths on Linux, SChannel on Windows |

```sh
sbe-inspect https://<host>/schemas/car.xml < capture.bin
```

## From a program

The filter is `ergo_sbe_inspect::filter::run` over any reader and writer, with
the same options; `CatalogueBuilder::url` fetches a schema with the limits of
a `Fetch`.

## Next

- [Framing detection](framing.md): the framings and their names.
- [How a reading is chosen](ranking.md): why a message is `Exact`,
  `TemplateOnly` or `Inferred`.
