# Buffer sizing guide

The rule table is [Buffer sizing](../sbe/core-concepts/buffer-sizing.md):
`compute_length_with_header` for a fixed message,
`try_compute_length_with_header` for var-data and groups of fixed-size entries,
the staged `*EncodedLength` builder when a group's entries have their own
groups or var-data, and no guessed buffer.

A fixed message is a stack array of the length that page names:

```rust,no_run
  let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];
```
