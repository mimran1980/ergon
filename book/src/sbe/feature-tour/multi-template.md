# Multi-template dispatch

`AnyMessage` is an enum with one variant per message of the schema, holding that
message's decoder. Which call to use depends on whether you know where a message
ends. The SBE header identifies the template (message type) but does not
give the full frame length. With a known boundary you can skip an unknown
template and keep reading.

| You have | Call | A message id the schema does not have |
|---|---|---|
| One message per frame, as most transports deliver them | `AnyMessage::decode_frame` | `AnyMessage::Unknown`: skip it |
| A length prefix or a known fixed frame size | `FrameCursor` with the matching `FramingPolicy` | `AnyMessage::Unknown` inside the decoded frame |
| Variable-size messages one after another, without lengths | `AnyMessage::try_decode` | `Err` because the next message cannot be found |

`LengthPrefixU16Le` and `LengthPrefixU32Le` read a little-endian 16-bit or
32-bit count of the bytes **after** the prefix. `Fixed(n)` takes `n` bytes
per frame with no prefix. A cursor stops after its first error.

A venue can add a message type on any day, so read a feed with `decode_frame`:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_decode_frame}}
```

Two messages in one buffer, with `try_decode`:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_any_message}}
```
*(Both from the `sbe-feature-tour` sample.)*

More: [Multi-message framing](../../cluster/chained-decoding.md#anymessage-dispatch).
