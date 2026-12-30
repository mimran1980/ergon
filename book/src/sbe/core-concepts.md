# Core concepts

- Use a [checked constructor](core-concepts/trust-boundary.md) such as `try_decode` for external bytes. Bare `decode` returns an error for wrong identifiers but can panic on a short buffer.
- [Named stages](core-concepts/wire-order-stages.md) enforce schema order. If bids come first, calling `asks` before `bids` fails to compile.
- [Size the buffer](core-concepts/buffer-sizing.md) to get the exact byte count before writing.
- [Read fields in place](core-concepts/flyweight-vs-struct.md) while you hold the buffer. Copy a whole struct to keep the values after buffer reuse.
- Check [composite layout and byte order](core-concepts/composite-layout.md) before copying bytes. A Rust `repr(C)` struct can have padding between fields.
