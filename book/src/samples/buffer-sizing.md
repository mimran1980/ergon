# Buffer sizing guide

All lengths here count bytes including the header. Use the [rule
table](../sbe/core-concepts/buffer-sizing.md) to choose a method.

- For a fixed message, use `compute_length_with_header`.
- For variable data and groups of fixed-size entries, use
  `try_compute_length_with_header`.
- For entries with their own groups or variable data, use the staged
  `*EncodedLength` builder.

A fixed message is a stack array of the length that page names:

```rust,no_run
  let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];
```
