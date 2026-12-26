# Multi-template dispatch

`AnyMessage` is an enum with one variant per message of the schema, holding that
message's decoder. Which call to use depends on whether you know where a message
ends, because an SBE header does not say it.

| You have | Call | A message id the schema does not have |
|---|---|---|
| One message per frame, as most transports deliver them | `AnyMessage::decode_frame` | `AnyMessage::Unknown`: skip it |
| Messages with a length in front of each | `FrameCursor` | the same |
| Messages one after another, with no lengths | `AnyMessage::try_decode` | an `Err`: the next message cannot be found |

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
