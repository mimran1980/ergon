# Unsafe code and the trust boundary

The unsafe strategy came from me, not from a model spontaneously "optimising"
the project. Official-style codecs separate a checked setup from a trusted hot
path, and I wanted no repeated dynamic bounds check for every constant schema
offset once the required block length has been proved.

The shipped design has three tiers:

| Tier | Behaviour |
|---|---|
| `try_*` (`try_wrap`, `try_decode`) | Return `Result` and validate extents once. Use on untrusted input. |
| bare names (`wrap`, `decode`) | Panic on a short buffer. `decode` still returns a `Result` for a bad header field. |
| `unsafe *_unchecked` | Skip the check. For callers that prove the requirement themselves. |

I asked the agents to try several unsafe optimisations and measure them. Many
did not help materially, so I removed them. Unsafe stays only where Rust's
borrowing model requires it or a repeatable hot-path benchmark justifies the
audit burden. One retained example came from the Cluster codec benchmark:
generated setters using checked slice ranges were 1.19× and 1.28× slower than
the reference path. Once the wrapping boundary had proved the fixed block was
present, `get_unchecked_mut` for compile-time offsets restored parity.

The policy is not "unsafe is fast":

> If the invariant can be stated and established, and the benchmark shows a
> meaningful need, or Rust borrowing requires the internal operation, unsafe may
> be justified. Otherwise use safe Rust.

A safe public API does not remove the need to audit the internal unsafe
invariants. Users evaluating the crate should include those trust boundaries in
their review.
