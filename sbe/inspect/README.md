# ergo-sbe-inspect

[![Book](https://img.shields.io/badge/book-mimran1980.github.io%2Fergon-blue)](https://mimran1980.github.io/ergon/inspect/overview.html)

Decode [SBE](https://github.com/aeron-io/simple-binary-encoding) bytes at run
time, with no compile step. Load any number of schemas, give it bytes, and it
says which message of which schema they most likely hold, how sure that is, and
prints them. Two forms:

- `sbe-inspect`, a pipe filter that decodes what it recognises and passes the
  rest through byte for byte;
- a library over [`ergo-sbe`](https://crates.io/crates/ergo-sbe)'s schema IR.

Part of [ergon](https://github.com/mimran1980/ergon). 0.x alpha: any release
may change the API. Written with heavy AI assistance
([disclosure](https://mimran1980.github.io/ergon/project/ai-assistance.html)).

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
```

## First three commands

A one-message schema, saved as `ping.xml`:

```xml
<messageSchema package="demo" id="9" version="0">
  <types><composite name="messageHeader">
    <type name="blockLength" primitiveType="uint16"/>
    <type name="templateId" primitiveType="uint16"/>
    <type name="schemaId" primitiveType="uint16"/>
    <type name="version" primitiveType="uint16"/>
  </composite></types>
  <message name="Ping" id="1"><field name="seq" id="1" type="uint32"/></message>
</messageSchema>
```

One message (header: block length 4, template 1, schema 9, version 0; then
`seq` = 7), decoded three ways:

```sh
printf '\004\000\001\000\011\000\000\000\007\000\000\000' > ping.bin
sbe-inspect ping.xml --format compact < ping.bin
```

```text
Exact Ping { seq: 7 }
```

```sh
sbe-inspect ping.xml --format pretty < ping.bin
```

```text
Ping  Exact  schema 9 v0 (demo)  template 1  wire v0 blockLength 4  12 bytes  complete  evidence: +header ids found, +version equal, +ends exactly
  seq: 7
```

```sh
sbe-inspect ping.xml --format json < ping.bin
```

```text
{"type":"message","class":"Exact","message":"Ping","schema":{"package":"demo","id":9,"version":0},"template":1,"header":{"blockLength":4,"templateId":1,"schemaId":9,"version":0},"actingVersion":0,"actingBlockLength":4,"consumed":12,"complete":true,"truncated":null,"evidence":[{"kind":"header ids found","against":false,"at":""},{"kind":"version equal","against":false,"at":""},{"kind":"ends exactly","against":false,"at":""}],"fields":{"seq":7},"trailing":null}
```

Input it does not recognise comes out unchanged when standard output is not a
terminal. `--strict` makes that exit status 1:

| Exit | When |
|---|---|
| 0 | done, even when nothing was decoded |
| 1 | `--strict`, and some input was not recognised |
| 2 | bad arguments, a schema that does not load, or an I/O error |

Use `sbe-inspect --schema-dir schemas --recursive --glob '*-sbe.xml' < capture.bin`
to look for self-contained schemas. The default pattern is `*.xml` and the
default scan covers one directory. The tool reports loaded and rejected files
in path order on stderr and silently passes over XML with another root element.

Schema validation is strict by default. Add `--lenient` to recover safe
duplicates and continue a directory scan past bad files. Later fixed fields
with a duplicate name can be hidden while their wire slots are preserved.
Equivalent duplicate templates and types keep the first declaration. Each
skip names what was kept. Conflicting wire definitions still reject the schema.

`sbe-inspect --help` lists every option; the
[filter chapter](https://mimran1980.github.io/ergon/inspect/filter.html) covers
framing, log lines, streaming and schema URLs.

## Compare two schema versions

`sbe-inspect compat old.xml new.xml` reads two local schemas and prints
changes to stdout. It matches templates and fields by ID within their
parent, so renaming a field or spelling out its computed offset is fine.
An appended fixed field must have a `sinceVersion` newer than the old
schema. This works in group entries too.

Exit 0 means compatible under the [wire checks](../../docs/SBE_COMPATIBILITY.md#comparing-schema-versions).
Exit 1 means a break, such as a removed, moved or retyped field.
Exit 2 means the result is unknown or the command failed. Errors go to
stderr. The comparison never reads message bytes from stdin.

## As a library

```toml
[dependencies]
ergo-sbe-inspect = { version = "0.1", default-features = false }
```

```rust,ignore
let catalogue = Catalogue::builder().path("schemas/")?.build()?;
let mut inspector = Inspector::new(&catalogue);
let reading = inspector.inspect(&bytes); // never fails: unknown bytes are a reading
println!("{}", reading.compact());
```

The [crate documentation](https://docs.rs/ergo-sbe-inspect) has a complete,
tested example.

## Features

| Feature | Default | Adds | Needs |
|---|---|---|---|
| `cli` | yes | the `sbe-inspect` binary | |
| `http` | no | `https://` schema URLs | the platform's TLS and certificate store; OpenSSL headers to build on Linux |

## Safety

The filter reads standard input and the schemas you name and writes standard
output. It writes no file, except that with `http` a fetched schema is cached
under `$XDG_CACHE_HOME/sbe-inspect` (else `~/.cache/sbe-inspect`). Every
decoded string is escaped, so neither a payload nor a schema can send control
characters to a terminal.

## In a Kubernetes pod

It is a filter, so it needs no capability, no shared memory and no network
(without schema URLs). Put the schemas in a volume (a ConfigMap, say) and pipe
into it. With schema URLs in a pod whose root filesystem is read-only, point
`XDG_CACHE_HOME` at a writable volume (an `emptyDir`).

To read a file that is in a pod with the filter on your own machine:

```sh
kubectl exec POD -- cat /data/capture.bin | sbe-inspect schemas/
```

## Licence

Apache-2.0.
